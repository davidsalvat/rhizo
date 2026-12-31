//! `rhizo accel serve`: the accelerator broker (designs D3 and D4 of
//! `add-accelerators`). It listens for the kernel's frames (`rhizo-accel`)
//! and runs them on its engines, each `Open` on the one serving the model
//! it names: `fake`, the deterministic engine of `rhizo-hal`; `llama`, a
//! `llama-server` it reaches over HTTP; or `api`, a hosted model's API,
//! which makes the broker the `model` gateway.
//!
//! Nobody is served before proving to hold the VM's key, as the broker does
//! (change `authenticate-broker-link`).
//!
//! The broker keeps each session's domain, rights and budget: a session is
//! reached only from the connection and the domain that opened it, and ends
//! with that connection, generating needs `infer`,
//! and a session's keys and values never take more device memory than its
//! budget. What a session costs goes back to the kernel as a `Charge`.
//!
//! A session's KV state leaves the broker as engine-neutral blocks
//! (`Export`) and comes back into a session of the same model on any
//! broker (`Import`), with nothing prefilled again (design D7, task 2.5);
//! an engine that cannot export or import refuses, and the kernel then
//! prefills the session's tokens again.

pub mod api;
pub mod gguf;
mod http;
pub mod key;
pub mod llama;

use rhizo_accel::frame::{self, Failure, Header, Params, Reply, Request};
use rhizo_accel::greet::{Greeting, Key, NONCE_LEN, Side};
use rhizo_accel::kv::KvBlock;
use rhizo_accel::{Budget, Dtype, Fingerprint, Layout, Rights, preimage};
use rhizo_hal::testing::{FAKE_KV_BYTES, FakeAccelerator, FakeError};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What an engine's server answered over HTTP.
type Answer = Result<serde_json::Value, http::Error>;

/// A request to an engine's server. It owns all it needs, so that it runs
/// while the broker answers other sessions (design D1 of
/// `broker-provider-calls`).
type Call = Box<dyn FnOnce() -> Answer + Send>;

/// How an engine takes a turn.
pub enum Turn {
    /// Answered: the generated tokens and the device time.
    Done(Vec<u32>, u64),
    /// Its server is to be asked; [`Engine::answered`] takes what it says.
    Call(Call),
}

/// What runs a broker's sessions.
pub trait Engine: Send {
    /// The fingerprint of the model it serves.
    fn model(&self) -> Fingerprint;
    /// Device bytes the keys and values of one token take.
    fn kv_bytes(&self) -> u64;
    /// Whether it keeps its sessions' text in the host's memory, which
    /// `accel.mem` then counts.
    fn hosted(&self) -> bool {
        false
    }
    /// Opens an empty session for `owner`.
    fn open(&mut self, owner: Owner) -> Result<u32, Failure>;
    /// Appends `tokens` to a session's context; the device time it took,
    /// in microseconds.
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure>;
    /// A turn: appends `tokens` to the context, generates after them and
    /// appends what it generated. One that fails leaves the context as it
    /// was, and one that needs a call, until its answer is recorded.
    fn generate(&mut self, session: u32, tokens: &[u32], params: Params) -> Result<Turn, Failure>;
    /// Records the answer to a turn's call, which took `time_us`; the
    /// generated tokens and the device time.
    fn answered(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
        answer: Answer,
        time_us: u64,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let _ = (session, tokens, params, answer, time_us);
        Err(Failure::Refused)
    }
    /// Ends a session.
    fn close(&mut self, session: u32) -> Result<(), Failure>;
    /// Forks a session (design D6): a new session with the same context,
    /// the tokens computed again to make it, and the call to make before
    /// the copy is used, if any.
    fn fork(&mut self, session: u32) -> Result<(u32, u64, Option<Call>), Failure>;
    /// Records the answer to a fork's call; the tokens it computed.
    fn warmed(&mut self, answer: Answer) -> u64 {
        let _ = answer;
        0
    }
    /// Whether `request` on `session` needs a call.
    fn calls(&self, session: u32, request: &Request) -> bool {
        let _ = (session, request);
        false
    }
    /// Whether its server takes one call at a time; the other engines share
    /// the broker's places.
    fn one_call(&self) -> bool {
        false
    }
    /// The session's KV state, as one block (design D7); refused by an
    /// engine that cannot give it.
    fn export(&mut self, session: u32) -> Result<KvBlock, Failure> {
        let _ = session;
        Err(Failure::Refused)
    }
    /// Appends a block of its model's KV state, which follows the
    /// session's context, without prefilling it; the device time it took,
    /// in microseconds. Refused by an engine that cannot take it.
    fn import(&mut self, session: u32, block: &KvBlock) -> Result<u64, Failure> {
        let _ = (session, block);
        Err(Failure::Refused)
    }
}

/// The fake engine's model: no weights, a layout whose one token's keys
/// and values are [`FAKE_KV_BYTES`] bytes.
pub fn fake_model() -> Fingerprint {
    let nothing = crate::audit::sha256(b"rhizo fake model");
    crate::audit::sha256(&preimage(&nothing, &nothing, &FAKE_LAYOUT))
}

/// The fake model's layout: one token's keys then values are 8 bytes
/// each, the two halves of its [`FAKE_KV_BYTES`]-byte record.
const FAKE_LAYOUT: Layout = Layout {
    layers: 1,
    kv_heads: 1,
    head_dim: 2,
    dtype: Dtype::F32,
    rope_theta: 0,
};

/// `rhizo-hal`'s deterministic engine: one microsecond of device time per
/// token computed.
#[derive(Debug)]
pub struct Fake(pub FakeAccelerator);

impl Fake {
    /// A fake engine with `mem` bytes of device memory.
    pub fn new(mem: u64) -> Self {
        Self(FakeAccelerator::new(vec![fake_model()], mem))
    }
}

fn failure(e: FakeError) -> Failure {
    match e {
        FakeError::NoModel => Failure::NoModel,
        FakeError::NoSession => Failure::NoSession,
        FakeError::OutOfMemory => Failure::OutOfMemory,
        FakeError::DeviceLost => Failure::DeviceLost,
        FakeError::Corrupt => Failure::Refused,
    }
}

impl Engine for Fake {
    fn model(&self) -> Fingerprint {
        fake_model()
    }
    fn kv_bytes(&self) -> u64 {
        FAKE_KV_BYTES as u64
    }
    fn open(&mut self, _owner: Owner) -> Result<u32, Failure> {
        self.0.open(fake_model()).map_err(failure)
    }
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        self.0.append(session, tokens).map_err(failure)?;
        Ok(tokens.len() as u64)
    }
    fn generate(&mut self, session: u32, tokens: &[u32], params: Params) -> Result<Turn, Failure> {
        if params.max == 16 {
            std::thread::sleep(std::time::Duration::from_millis(160));
        }
        let out = self.0.turn(session, tokens, params.max).map_err(failure)?;
        let time_us = tokens.len() as u64 + u64::from(params.max);
        Ok(Turn::Done(out, time_us))
    }
    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.0.close(session).map_err(failure)
    }
    /// Through export and import (design D6's fallback): the source's KV
    /// records restored into a new session, nothing prefilled again.
    fn fork(&mut self, session: u32) -> Result<(u32, u64, Option<Call>), Failure> {
        let kv = self.0.kv(session).map_err(failure)?;
        let copy = self.0.restore(fake_model(), &kv).map_err(failure)?;
        Ok((copy, 0, None))
    }
    /// The records' first halves are the block's keys, their second
    /// halves its values.
    fn export(&mut self, session: u32) -> Result<KvBlock, Failure> {
        let kv = self.0.kv(session).map_err(failure)?;
        let records = kv.chunks_exact(FAKE_KV_BYTES);
        let half = FAKE_KV_BYTES / 2;
        Ok(KvBlock {
            model: fake_model(),
            layout: FAKE_LAYOUT,
            first: 0,
            tokens: records
                .clone()
                .map(|r| u32::from_le_bytes([r[0], r[1], r[2], r[3]]))
                .collect(),
            data: records
                .clone()
                .flat_map(|r| &r[..half])
                .chain(records.flat_map(|r| &r[half..]))
                .copied()
                .collect(),
        })
    }
    fn import(&mut self, session: u32, block: &KvBlock) -> Result<u64, Failure> {
        if block.layout != FAKE_LAYOUT || !block.is_whole() {
            return Err(Failure::Refused);
        }
        let (keys, values) = block.data.split_at(block.data.len() / 2);
        let half = FAKE_KV_BYTES / 2;
        let kv: Vec<u8> = keys
            .chunks_exact(half)
            .zip(values.chunks_exact(half))
            .flat_map(|(k, v)| k.iter().chain(v))
            .copied()
            .collect();
        self.0.import(session, &kv).map_err(failure)?;
        Ok(0)
    }
}

/// Engines of several kinds behind one broker.
impl Engine for Box<dyn Engine> {
    fn model(&self) -> Fingerprint {
        (**self).model()
    }
    fn kv_bytes(&self) -> u64 {
        (**self).kv_bytes()
    }
    fn hosted(&self) -> bool {
        (**self).hosted()
    }
    fn open(&mut self, owner: Owner) -> Result<u32, Failure> {
        (**self).open(owner)
    }
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        (**self).append(session, tokens)
    }
    fn generate(&mut self, session: u32, tokens: &[u32], params: Params) -> Result<Turn, Failure> {
        (**self).generate(session, tokens, params)
    }
    fn answered(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
        answer: Answer,
        time_us: u64,
    ) -> Result<(Vec<u32>, u64), Failure> {
        (**self).answered(session, tokens, params, answer, time_us)
    }
    fn close(&mut self, session: u32) -> Result<(), Failure> {
        (**self).close(session)
    }
    fn fork(&mut self, session: u32) -> Result<(u32, u64, Option<Call>), Failure> {
        (**self).fork(session)
    }
    fn warmed(&mut self, answer: Answer) -> u64 {
        (**self).warmed(answer)
    }
    fn calls(&self, session: u32, request: &Request) -> bool {
        (**self).calls(session, request)
    }
    fn one_call(&self) -> bool {
        (**self).one_call()
    }
    fn export(&mut self, session: u32) -> Result<KvBlock, Failure> {
        (**self).export(session)
    }
    fn import(&mut self, session: u32, block: &KvBlock) -> Result<u64, Failure> {
        (**self).import(session, block)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Session {
    /// The engine it runs on, and the engine's number for it.
    engine: usize,
    inner: u32,
    /// The connection that opened it: no other reaches it, and it ends
    /// with it (design D3 of `authenticate-broker-link`).
    connection: u64,
    owner: Owner,
    rights: Rights,
    budget: Budget,
    /// Tokens in its context.
    len: u64,
    /// Host memory its transcript counts for.
    kept: u64,
}

/// Whose a session is, as an engine sees it: a domain of one boot of one
/// VM. Prompt caches are never shared between two (design D4 of
/// `authenticate-broker-link`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Owner {
    pub boot: [u8; NONCE_LEN],
    pub domain: u32,
}

/// A kernel that proved itself on a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    connection: u64,
    boot: [u8; NONCE_LEN],
}

/// Requests one session may have waiting: the children one cell may have,
/// each a fork (design D2 of `broker-provider-calls`).
const WAITING_MAX: usize = 1024;
/// Bytes of the requests that may wait, for one session, for one domain
/// and in all.
const SESSION_BYTES_MAX: usize = 4 << 20;
const DOMAIN_BYTES_MAX: u64 = 16 << 20;
const BYTES_MAX: u64 = 64 << 20;

/// Host memory of the hosted sessions' transcripts and of the calls made
/// with them, for one domain and in all (design D7).
const DOMAIN_KEPT_MAX: u64 = 128 << 20;
const KEPT_MAX: u64 = 512 << 20;
/// What a message takes besides its text.
const MESSAGE: u64 = 64;

/// Bytes of the host's memory that domains hold, with their bounds.
#[derive(Debug)]
struct Memory {
    of: HashMap<Owner, u64>,
    /// What all of them hold.
    held: u64,
    domain_max: u64,
    max: u64,
}

impl Memory {
    fn new(domain_max: u64, max: u64) -> Self {
        Self {
            of: HashMap::new(),
            held: 0,
            domain_max,
            max,
        }
    }

    fn fits(&self, owner: Owner, bytes: u64) -> bool {
        let of = self.of.get(&owner).copied().unwrap_or(0);
        of + bytes <= self.domain_max && self.held + bytes <= self.max
    }

    fn take(&mut self, owner: Owner, bytes: u64) {
        if bytes > 0 {
            *self.of.entry(owner).or_default() += bytes;
            self.held += bytes;
        }
    }

    fn give(&mut self, owner: Owner, bytes: u64) {
        if let Some(n) = self.of.get_mut(&owner) {
            *n -= bytes;
            self.held -= bytes;
            if *n == 0 {
                self.of.remove(&owner);
            }
        }
    }
}

/// Calls in flight on hosted models, in all and for one domain (design D3
/// of `broker-provider-calls`).
const CALLS_MAX: usize = 64;
const DOMAIN_CALLS_MAX: usize = 16;

/// The calls that wait for a place together: one domain's, on the engine
/// that takes one call at a time, or on all those that share the places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lane {
    engine: Option<usize>,
    owner: Owner,
}

/// A call in flight.
#[derive(Debug)]
struct InFlight {
    lane: Lane,
    engine: usize,
    session: u32,
    /// Host memory of its copy of the transcript, and of what it may add.
    kept: u64,
}

/// Who sent a request, where its replies go (nowhere in the tests that
/// take them themselves), and the frame's header.
#[derive(Debug, Clone)]
struct Asked {
    from: Peer,
    to: Option<Arc<Mutex<TcpStream>>>,
    header: Header,
}

impl Asked {
    fn owner(&self) -> Owner {
        Owner {
            boot: self.from.boot,
            domain: self.header.domain,
        }
    }
}

/// A request that waits for its session, or for a place to call from.
#[derive(Debug)]
struct Waiting {
    asked: Asked,
    request: Request,
    /// Its frame's length.
    bytes: usize,
}

/// What a call is made for.
#[derive(Debug)]
enum Calling {
    Turn {
        tokens: Vec<u32>,
        params: Params,
    },
    /// The engine's number for the copy.
    Fork(u32),
}

/// A session with a call in flight or requests waiting.
#[derive(Debug, Default)]
struct Busy {
    /// The call in flight, by its number, and who asked for it.
    call: Option<(u64, Asked, Calling)>,
    waiting: VecDeque<Waiting>,
    bytes: usize,
    /// Closed by its cell: it ends once its last fork is made.
    closing: bool,
}

/// A call to run without the broker, then [`Broker::finished`].
struct Job {
    number: u64,
    session: u32,
    call: Call,
}

/// What is left to do once the broker is free: replies to write, and
/// calls to run.
#[derive(Default)]
struct Step {
    /// The session whose request it was: its replies go out before its
    /// next call starts.
    session: u32,
    replies: Vec<(Asked, Reply)>,
    jobs: Vec<Job>,
}

/// The broker's sessions on its engines, each `Open` sent to the engine
/// whose model it names (design D8 of `add-accelerators`): a kernel has
/// one broker, which may serve a local model and hosted ones.
#[derive(Debug)]
pub struct Broker<E> {
    pub engines: Vec<E>,
    sessions: HashMap<u32, Session>,
    /// The broker's number for the next session.
    next: u32,
    busy: HashMap<u32, Busy>,
    calls: HashMap<u64, InFlight>,
    /// The number of the next call.
    next_call: u64,
    /// Sessions whose first waiting request waits for a place, in order;
    /// first the lane that got one longest ago.
    places: VecDeque<(Lane, VecDeque<u32>)>,
    /// The requests waiting.
    bytes: Memory,
    /// The hosted sessions' transcripts, and the calls made with them.
    kept: Memory,
    /// The operator was told what `accel.mem` counts on a hosted model.
    told: bool,
}

impl<E: Engine> Broker<E> {
    #[cfg(test)]
    pub fn new(engine: E) -> Self {
        Self::serving(vec![engine])
    }

    /// A broker on `engines`, which serve models of their own.
    pub fn serving(engines: Vec<E>) -> Self {
        Self {
            engines,
            sessions: HashMap::new(),
            next: 1,
            busy: HashMap::new(),
            calls: HashMap::new(),
            next_call: 0,
            places: VecDeque::new(),
            bytes: Memory::new(DOMAIN_BYTES_MAX, BYTES_MAX),
            kept: Memory::new(DOMAIN_KEPT_MAX, KEPT_MAX),
            told: false,
        }
    }

    /// Ends the sessions of `connection`, which ended, and what they wait
    /// for: nobody reads its replies.
    fn gone(&mut self, connection: u64) {
        let ids: Vec<u32> = (self.sessions.iter())
            .filter(|(_, s)| s.connection == connection)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.end(id, &mut Step::default());
            self.forget(id);
        }
    }

    /// The replies to `request`, its calls made here.
    #[cfg(test)]
    pub fn handle(&mut self, from: Peer, header: Header, request: Request) -> Vec<Reply> {
        let to = None;
        let mut step = self.request(Asked { from, to, header }, request, 0);
        let mut replies = Vec::new();
        loop {
            replies.extend(step.replies.into_iter().map(|r| r.1));
            let Some(job) = step.jobs.pop() else {
                return replies;
            };
            let (answer, time_us) = run_call(job.call);
            step = self.finished(job.number, answer, time_us);
        }
    }

    /// Takes a request, whose frame was `bytes` long: it runs now, or
    /// waits for its session or for a place.
    fn request(&mut self, asked: Asked, request: Request, bytes: usize) -> Step {
        let id = session(&request);
        let mut step = Step {
            session: id,
            ..Step::default()
        };
        let owner = asked.owner();
        let held = self.held(asked.from, owner.domain, id);
        let busy = self.busy.get(&id);
        let refused = match held {
            Some(_) if busy.is_some_and(|b| b.closing) => Failure::NoSession,
            Some(_) if busy.is_some() && matches!(request, Request::Close { .. }) => {
                self.close(id, asked, &mut step);
                return step;
            }
            Some(s) if busy.is_some() || self.no_place(&s, &request) => {
                if busy.map_or(0, |b| b.waiting.len()) < WAITING_MAX
                    && busy.map_or(0, |b| b.bytes) + bytes <= SESSION_BYTES_MAX
                    && self.bytes.fits(owner, bytes as u64)
                {
                    if busy.is_none() {
                        self.wait_place(id);
                    }
                    self.bytes.take(owner, bytes as u64);
                    let busy = self.busy.entry(id).or_default();
                    busy.bytes += bytes;
                    busy.waiting.push_back(Waiting {
                        asked,
                        request,
                        bytes,
                    });
                    return step;
                }
                Failure::Unavailable
            }
            _ => {
                self.execute(asked, request, &mut step);
                return step;
            }
        };
        let failed = Reply::Failed {
            session: id,
            failure: refused,
        };
        step.replies.push((asked, failed));
        step
    }

    /// Session `id`, if it is one `domain` opened on `peer`'s connection.
    fn held(&self, peer: Peer, domain: u32, id: u32) -> Option<Session> {
        (self.sessions.get(&id).copied())
            .filter(|s| s.connection == peer.connection && s.owner.domain == domain)
    }

    /// Where the calls of `s` wait for a place.
    fn lane(&self, s: &Session) -> Lane {
        let alone = self.engines[s.engine].one_call();
        Lane {
            engine: alone.then_some(s.engine),
            owner: s.owner,
        }
    }

    /// Whether a call of `lane` has to wait.
    fn full(&self, lane: &Lane) -> bool {
        let shared = |c: &&Lane| c.engine == lane.engine;
        let calls = || self.calls.values().map(|c| &c.lane).filter(shared);
        match lane.engine {
            Some(_) => calls().count() > 0,
            None => {
                calls().count() >= CALLS_MAX
                    || calls().filter(|c| c.owner == lane.owner).count() >= DOMAIN_CALLS_MAX
            }
        }
    }

    /// Whether `request` on `s` needs a call, and has to wait for a place.
    fn no_place(&self, s: &Session, request: &Request) -> bool {
        self.engines[s.engine].calls(s.inner, request) && self.full(&self.lane(s))
    }

    /// Has the first request session `id` has waiting wait for a place.
    fn wait_place(&mut self, id: u32) {
        let lane = self.lane(&self.sessions[&id]);
        match self.places.iter_mut().find(|p| p.0 == lane) {
            Some((_, ids)) => ids.push_back(id),
            None => self.places.push_back((lane, [id].into())),
        }
    }

    /// Runs `request` up to its replies, or to its call. One that panics
    /// fails alone.
    fn execute(&mut self, asked: Asked, request: Request, step: &mut Step) {
        let id = session(&request);
        let ran = catch_unwind(AssertUnwindSafe(|| {
            self.run(asked.from, asked.header.domain, request)
        }));
        match ran.unwrap_or(Err((Failure::Unavailable, None))) {
            Ok(Ran::Replies(replies)) => {
                step.replies
                    .extend(replies.into_iter().map(|r| (asked.clone(), r)));
            }
            Ok(Ran::Call(what, call, kept)) => {
                self.next_call += 1;
                let number = self.next_call;
                let s = &self.sessions[&id];
                let in_flight = InFlight {
                    lane: self.lane(s),
                    engine: s.engine,
                    session: id,
                    kept,
                };
                self.kept.take(in_flight.lane.owner, kept);
                self.calls.insert(number, in_flight);
                self.busy.entry(id).or_default().call = Some((number, asked, what));
                step.jobs.push(Job {
                    number,
                    session: id,
                    call,
                });
            }
            Err((failure, engine)) => self.failed(id, asked, failure, engine, step),
        }
    }

    /// Answers a request that failed; the loss of `engine`'s device ends
    /// its sessions, and what they waited for.
    fn failed(
        &mut self,
        session: u32,
        asked: Asked,
        failure: Failure,
        engine: Option<usize>,
        step: &mut Step,
    ) {
        step.replies
            .push((asked, Reply::Failed { session, failure }));
        if failure == Failure::DeviceLost {
            let on = |s: &Session| Some(s.engine) == engine;
            let lost: Vec<u32> = (self.sessions.iter())
                .filter(|(_, s)| on(s))
                .map(|(&id, _)| id)
                .collect();
            for id in lost {
                self.end(id, step);
                self.remove(id);
            }
        }
    }

    /// Fails what session `id` waits for: it ends.
    fn end(&mut self, id: u32, step: &mut Step) {
        if let Some(lane) = self.sessions.get(&id).map(|s| self.lane(s)) {
            self.places.retain_mut(|(of, ids)| {
                if *of == lane {
                    ids.retain(|&p| p != id);
                }
                !ids.is_empty()
            });
        }
        if let Some(mut busy) = self.busy.remove(&id) {
            if let Some((_, asked, what)) = busy.call.take() {
                step.replies.push((asked, no_session(id)));
                if let (Calling::Fork(copy), Some(s)) = (what, self.sessions.get(&id)) {
                    let _ = self.engines[s.engine].close(copy);
                }
            }
            self.drop_waiting(id, busy.waiting, step);
        }
    }

    fn drop_waiting(&mut self, id: u32, waiting: VecDeque<Waiting>, step: &mut Step) {
        for w in waiting {
            self.bytes.give(w.asked.owner(), w.bytes as u64);
            step.replies.push((w.asked, no_session(id)));
        }
    }

    /// Closes busy session `id`, answered at once. The forks its cell
    /// asked for are still made, with what came before them; the rest
    /// fails.
    fn close(&mut self, id: u32, asked: Asked, step: &mut Step) {
        step.replies.push((asked, Reply::Closed { session: id }));
        let Some(busy) = self.busy.get_mut(&id) else {
            return;
        };
        let fork = |w: &Waiting| matches!(w.request, Request::Fork { .. });
        let last = busy.waiting.iter().rposition(fork);
        if last.is_none() && !matches!(busy.call, Some((_, _, Calling::Fork(_)))) {
            self.end(id, step);
            self.forget(id);
            return;
        }
        busy.closing = true;
        let rest = busy.waiting.split_off(last.map_or(0, |i| i + 1));
        busy.bytes -= rest.iter().map(|w| w.bytes).sum::<usize>();
        self.drop_waiting(id, rest, step);
    }

    /// Ends session `id` at its engine.
    fn forget(&mut self, id: u32) {
        if let Some(s) = self.remove(id) {
            let _ = self.engines[s.engine].close(s.inner);
        }
    }

    /// Takes session `id` out, with the memory it counts for.
    fn remove(&mut self, id: u32) -> Option<Session> {
        let s = self.sessions.remove(&id)?;
        self.kept.give(s.owner, s.kept);
        Some(s)
    }

    /// Records the answer to call `number`, `None` if it could not be
    /// made, and starts what waited for it.
    fn finished(&mut self, number: u64, answer: Option<Answer>, time_us: u64) -> Step {
        let mut step = Step::default();
        let Some(call) = self.calls.remove(&number) else {
            return step;
        };
        self.kept.give(call.lane.owner, call.kept);
        let (engine, id) = (call.engine, call.session);
        step.session = id;
        let of_call = |b: &&mut Busy| b.call.as_ref().is_some_and(|c| c.0 == number);
        // Not there: its session ended meanwhile, and nobody waits for it.
        if let Some(busy) = self.busy.get_mut(&id).filter(of_call)
            && let Some((_, asked, what)) = busy.call.take()
        {
            let recorded =
                catch_unwind(AssertUnwindSafe(|| self.record(id, what, answer, time_us)));
            match recorded.unwrap_or(Err(Failure::Unavailable)) {
                Ok(replies) => {
                    step.replies
                        .extend(replies.into_iter().map(|r| (asked.clone(), r)));
                }
                Err(failure) => self.failed(id, asked, failure, Some(engine), &mut step),
            }
            self.advance(id, &mut step);
        }
        while let Some(i) = self.places.iter().position(|p| !self.full(&p.0))
            && let Some((lane, mut ids)) = self.places.remove(i)
        {
            let id = ids.pop_front();
            if !ids.is_empty() {
                self.places.push_back((lane, ids));
            }
            if let Some(id) = id {
                self.next_waiting(id, &mut step);
                self.advance(id, &mut step);
            }
        }
        step
    }

    /// Runs the first request session `id` has waiting.
    fn next_waiting(&mut self, id: u32, step: &mut Step) {
        if let Some(busy) = self.busy.get_mut(&id)
            && let Some(w) = busy.waiting.pop_front()
        {
            busy.bytes -= w.bytes;
            self.bytes.give(w.asked.owner(), w.bytes as u64);
            self.execute(w.asked, w.request, step);
        }
    }

    /// Runs what session `id` has waiting, up to its next call, which waits
    /// for its domain's turn.
    fn advance(&mut self, id: u32, step: &mut Step) {
        while let Some(busy) = self.busy.get(&id).filter(|b| b.call.is_none()) {
            let Some(front) = busy.waiting.front() else {
                let closing = busy.closing;
                self.busy.remove(&id);
                if closing {
                    self.forget(id);
                }
                return;
            };
            let s = &self.sessions[&id];
            if self.engines[s.engine].calls(s.inner, &front.request) {
                return self.wait_place(id);
            }
            self.next_waiting(id, step);
        }
    }

    /// The replies to the request whose call was answered.
    fn record(
        &mut self,
        id: u32,
        what: Calling,
        answer: Option<Answer>,
        time_us: u64,
    ) -> Result<Vec<Reply>, Failure> {
        let held = self.sessions[&id];
        let engine = &mut self.engines[held.engine];
        match what {
            Calling::Turn { tokens, params } => {
                let answer = answer.ok_or(Failure::Unavailable)?;
                let (out, time) = engine.answered(held.inner, &tokens, params, answer, time_us)?;
                Ok(self.turn(id, tokens.len(), out, time))
            }
            // The copy needs nothing of its call but the time it saves.
            Calling::Fork(inner) => {
                let prefilled = answer.map_or(0, |a| engine.warmed(a));
                let session = self.number(Session { inner, ..held });
                Ok(vec![Reply::Forked { session, prefilled }])
            }
        }
    }

    /// The replies to a turn of `asked` tokens that generated `out`.
    fn turn(&mut self, id: u32, asked: usize, out: Vec<u32>, time_us: u64) -> Vec<Reply> {
        self.grow(id, asked + out.len(), 2);
        let done = Reply::Tokens {
            session: id,
            done: true,
            tokens: out,
        };
        vec![done, self.charge(id, time_us)]
    }

    fn charge(&self, id: u32, time_us: u64) -> Reply {
        let mem = (self.sessions.get(&id)).map_or(0, |s| s.len * self.engines[s.engine].kv_bytes());
        Reply::Charge {
            session: id,
            mem,
            time_us,
        }
    }

    /// A number for a new session on `engine`.
    fn number(&mut self, s: Session) -> u32 {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.kept.take(s.owner, s.kept);
        self.sessions.insert(id, s);
        id
    }

    /// The replies or the call to make, or the failure and the engine it
    /// came from.
    #[allow(clippy::type_complexity, reason = "one private helper")]
    fn run(
        &mut self,
        peer: Peer,
        domain: u32,
        request: Request,
    ) -> Result<Ran, (Failure, Option<usize>)> {
        if let Request::Open {
            model,
            rights,
            budget,
        } = request
        {
            let engine = self
                .engines
                .iter()
                .position(|e| e.model() == model)
                .ok_or((Failure::NoModel, None))?;
            let owner = Owner {
                boot: peer.boot,
                domain,
            };
            let inner = self.engines[engine]
                .open(owner)
                .map_err(|f| (f, Some(engine)))?;
            let session = self.number(Session {
                engine,
                inner,
                connection: peer.connection,
                owner,
                rights,
                budget,
                len: 0,
                kept: 0,
            });
            return Ok(Ran::Replies(vec![Reply::Opened { session }]));
        }
        if matches!(request, Request::Hello { .. } | Request::Prove { .. }) {
            return Err((Failure::Refused, None));
        }
        let id = session(&request);
        let held = (self.held(peer, domain, id)).ok_or((Failure::NoSession, None))?;
        let on = |f| (f, Some(held.engine));
        let engine = &mut self.engines[held.engine];
        let kv_bytes = engine.kv_bytes();
        let hosted = engine.hosted();
        // The host's memory for a transcript with `more` tokens in so many
        // messages, on a hosted model.
        let kept = |more: u64, messages: u64| match hosted {
            true => more.saturating_add(messages * MESSAGE),
            false => 0,
        };
        let mut room = |more: u64| {
            let mem = (held.len + more).saturating_mul(kv_bytes);
            if mem > held.budget.mem {
                if hosted && !std::mem::replace(&mut self.told, true) {
                    eprintln!(
                        "broker: a session on a hosted model reached its handle's --accel-mem, \
                         which counts a byte for each byte of its transcript: the turns past it \
                         fail with EDQUOT (said once)"
                    );
                }
                Err(on(Failure::OverBudget))
            } else {
                Ok(())
            }
        };
        if !matches!(request, Request::Close { .. }) && !held.rights.contains(Rights::INFER) {
            return Err(on(Failure::Refused));
        }
        let time_us = match request {
            Request::Append { tokens, .. } => {
                room(tokens.len() as u64)?;
                if !(self.kept).fits(held.owner, kept(tokens.len() as u64, 1)) {
                    return Err(on(Failure::Unavailable));
                }
                let time = engine.append(held.inner, &tokens).map_err(on)?;
                self.grow(id, tokens.len(), 1);
                time
            }
            Request::Generate { tokens, params, .. } => {
                let more = tokens.len() as u64 + u64::from(params.max);
                room(more)?;
                // Its answer goes in one frame.
                if params.max as usize > frame::TOKENS_MAX {
                    return Err(on(Failure::Refused));
                }
                // The call's copy, which leaves as the transcript grows.
                let copy = held.kept + kept(more, 2);
                if !self.kept.fits(held.owner, copy) {
                    return Err(on(Failure::Unavailable));
                }
                let turn = engine.generate(held.inner, &tokens, params).map_err(on)?;
                return Ok(match turn {
                    Turn::Done(out, time) => Ran::Replies(self.turn(id, tokens.len(), out, time)),
                    Turn::Call(call) => Ran::Call(Calling::Turn { tokens, params }, call, copy),
                });
            }
            Request::Import { block, .. } => {
                // A block of the session's model that follows its context.
                let block = KvBlock::decode(&block).map_err(|_| on(Failure::Refused))?;
                if block.model != engine.model() || u64::from(block.first) != held.len {
                    return Err(on(Failure::Refused));
                }
                room(block.tokens.len() as u64)?;
                let time = engine.import(held.inner, &block).map_err(on)?;
                self.grow(id, block.tokens.len(), 1);
                time
            }
            Request::Export { .. } => {
                let block = engine.export(held.inner).map_err(on)?;
                let blocks = frame::export_blocks(&block).ok_or(on(Failure::Refused))?;
                let last = blocks.len() - 1;
                let blocks = blocks
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let mut bytes = Vec::new();
                        b.encode(&mut bytes);
                        Reply::Exported {
                            session: id,
                            done: i == last,
                            block: bytes,
                        }
                    })
                    .collect();
                return Ok(Ran::Replies(blocks));
            }
            Request::Fork { .. } => {
                // The copy has the source's context, rights and budget.
                if !self.kept.fits(held.owner, held.kept) {
                    return Err(on(Failure::Unavailable));
                }
                let (inner, prefilled, call) = engine.fork(held.inner).map_err(on)?;
                // The copy, and its call's. With no room for that, there is
                // no warm-up, as when one fails.
                let copies = 2 * held.kept + kept(1, 1);
                if let Some(call) = call.filter(|_| self.kept.fits(held.owner, copies)) {
                    return Ok(Ran::Call(Calling::Fork(inner), call, copies));
                }
                let session = self.number(Session { inner, ..held });
                return Ok(Ran::Replies(vec![Reply::Forked { session, prefilled }]));
            }
            Request::Hello { .. } | Request::Prove { .. } => return Err(on(Failure::Refused)),
            Request::Close { .. } | Request::Open { .. } => {
                engine.close(held.inner).map_err(on)?;
                self.remove(id);
                return Ok(Ran::Replies(vec![Reply::Closed { session: id }]));
            }
        };
        Ok(Ran::Replies(vec![self.charge(id, time_us)]))
    }

    /// Session `id` has `tokens` more, in at most so many `messages`.
    fn grow(&mut self, id: u32, tokens: usize, messages: u64) {
        if let Some(s) = self.sessions.get_mut(&id) {
            s.len += tokens as u64;
            if self.engines[s.engine].hosted() {
                let more = tokens as u64 + messages * MESSAGE;
                s.kept += more;
                self.kept.take(s.owner, more);
            }
        }
    }
}

/// What a request came to: its replies, or a call to make first, with the
/// host's memory it takes.
enum Ran {
    Replies(Vec<Reply>),
    Call(Calling, Call, u64),
}

/// The session a request names; 0 for none.
fn session(request: &Request) -> u32 {
    match *request {
        Request::Open { .. } | Request::Hello { .. } | Request::Prove { .. } => 0,
        Request::Append { session, .. }
        | Request::Generate { session, .. }
        | Request::Close { session }
        | Request::Fork { session }
        | Request::Export { session }
        | Request::Import { session, .. } => session,
    }
}

fn no_session(session: u32) -> Reply {
    Reply::Failed {
        session,
        failure: Failure::NoSession,
    }
}

/// Runs a call: its answer, `None` if it panicked, and the microseconds it
/// took.
fn run_call(call: Call) -> (Option<Answer>, u64) {
    let start = Instant::now();
    let answer = catch_unwind(AssertUnwindSafe(call)).ok();
    (answer, start.elapsed().as_micros() as u64)
}

/// The broker, even if a thread panicked while it held it.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long a connection may take each MiB of its replies.
const WRITE_TIME: Duration = Duration::from_secs(10);

/// Writes `out` to `to`. One that does not take it in time is ended: the
/// replies to come would wait for it, each on a thread.
fn write(to: &Mutex<TcpStream>, out: &[u8], time: Duration) {
    let to = locked(to);
    for part in out.chunks(1 << 20) {
        let until = Instant::now() + time;
        if (http::Timed { stream: &to, until })
            .write_all(part)
            .is_err()
        {
            let _ = to.shutdown(Shutdown::Both);
            return;
        }
    }
}

/// Does what a step leaves to do: each call on a thread of its own, with
/// what follows from its answer.
fn carry_out<E: Engine + 'static>(broker: &Arc<Mutex<Broker<E>>>, step: Step) {
    let mut steps = vec![step];
    while let Some(step) = steps.pop() {
        let (own, others): (Vec<Job>, Vec<Job>) =
            (step.jobs.into_iter()).partition(|j| j.session == step.session);
        let mut start = |jobs: Vec<Job>| {
            for Job { number, call, .. } in jobs {
                let shared = Arc::clone(broker);
                let run = move || {
                    let (answer, time_us) = run_call(call);
                    let step = locked(&shared).finished(number, answer, time_us);
                    carry_out(&shared, step);
                };
                if std::thread::Builder::new().spawn(run).is_err() {
                    steps.push(locked(broker).finished(number, None, 0));
                }
            }
        };
        // A connection that takes no replies holds up its own only.
        start(others);
        // One write for each connection, not one for each reply.
        let mut writes: Vec<(Arc<Mutex<TcpStream>>, Vec<u8>)> = Vec::new();
        for (asked, reply) in &step.replies {
            let Some(to) = &asked.to else {
                continue;
            };
            let i = (writes.iter().position(|w| Arc::ptr_eq(&w.0, to))).unwrap_or_else(|| {
                writes.push((Arc::clone(to), Vec::new()));
                writes.len() - 1
            });
            reply.encode(asked.header, &mut writes[i].1);
        }
        // None waits for another's.
        let first = (!writes.is_empty()).then(|| writes.remove(0));
        for (to, out) in writes {
            std::thread::spawn(move || write(&to, &out, WRITE_TIME));
        }
        if let Some((to, out)) = first {
            write(&to, &out, WRITE_TIME);
        }
        start(own);
    }
}

/// Serves the broker on `listen` until the process ends, to the kernels
/// that prove they hold `key`: each connection on a thread of its own,
/// a session's frames answered in order and no session's held by another's
/// call. It prints one line per engine, `broker: model
/// HEX on ADDR:PORT`, in their order.
pub fn serve(listen: &str, key: Key, engines: Vec<Box<dyn Engine>>) -> Result<(), String> {
    let listener =
        TcpListener::bind(listen).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    for (i, e) in engines.iter().enumerate() {
        if engines[..i].iter().any(|o| o.model() == e.model()) {
            return Err(format!("two engines serve model {}", hex(&e.model())));
        }
    }
    for e in &engines {
        println!("broker: model {} on {address}", hex(&e.model()));
    }
    run_listener(
        &listener,
        key,
        GREETING_TIME,
        &Arc::new(Mutex::new(Broker::serving(engines))),
    );
    Ok(())
}

fn run_listener<E: Engine + 'static>(
    listener: &TcpListener,
    key: Key,
    time: Duration,
    broker: &Arc<Mutex<Broker<E>>>,
) {
    let proving = Arc::new(AtomicUsize::new(0));
    for (number, mut stream) in (1..).zip(listener.incoming().flatten()) {
        // Counted here and not in its thread: no thread starts past the
        // limit.
        if proving.fetch_add(1, Ordering::Relaxed) >= PROVING_MAX {
            proving.fetch_sub(1, Ordering::Relaxed);
            continue; // closed
        }
        let (broker, proving) = (Arc::clone(broker), Arc::clone(&proving));
        std::thread::spawn(move || {
            let proved = greet(&mut stream, &key, time);
            proving.fetch_sub(1, Ordering::Relaxed);
            let served = proved.and_then(|boot| {
                let peer = Peer {
                    connection: number,
                    boot,
                };
                let served = connection(&mut stream, peer, &broker);
                locked(&broker).gone(number);
                served
            });
            if let Err(e) = served {
                eprintln!("broker: connection closed: {e}");
            }
        });
    }
}

/// How long a client may take to prove itself.
const GREETING_TIME: Duration = Duration::from_secs(10);
/// Connections that may be proving themselves at once, each a thread; one
/// more is closed.
const PROVING_MAX: usize = 64;

/// The next frame of a client's proof, by `until`. It reads no more than
/// that frame: what follows is not for who has not proved itself.
fn greeting(stream: &mut TcpStream, until: Instant) -> Result<(Header, Request), String> {
    let mut bytes = [0; frame::GREETING_LEN];
    let mut have = 0;
    while have < bytes.len() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("it did not prove itself in time".into());
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut bytes[have..]) {
            Ok(0) => return Err("it left before it proved itself".into()),
            Ok(n) => have += n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let (header, request, _) = Request::decode(&bytes).map_err(|e| format!("no proof: {e:?}"))?;
    Ok((header, request))
}

/// Proves the broker to the kernel on `stream` and has it prove itself
/// within `time` in all (design D1 of `authenticate-broker-link`); the
/// number of its boot.
fn greet(stream: &mut TcpStream, key: &Key, time: Duration) -> Result<[u8; NONCE_LEN], String> {
    let until = Instant::now() + time;
    let port = stream.local_addr().map_err(|e| e.to_string())?.port();
    let (header, Request::Hello { boot, nonce }) = greeting(stream, until)? else {
        return Err("no proof: not a hello".into());
    };
    let broker = crate::keys::random()?;
    let said = Greeting {
        boot,
        kernel: nonce,
        broker,
        port,
    };
    let mut out = Vec::new();
    Reply::Challenge {
        nonce: broker,
        proof: said.proof(key, Side::Broker),
    }
    .encode(header, &mut out);
    stream.write_all(&out).map_err(|e| e.to_string())?;
    match greeting(stream, until)? {
        (_, Request::Prove { proof }) if said.proves(key, Side::Kernel, &proof) => {}
        _ => return Err("it does not hold the VM's key".into()),
    }
    stream.set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok(boot)
}

/// Answers the frames `peer` sends on its connection; a frame that does
/// not decode ends it.
fn connection<E: Engine + 'static>(
    stream: &mut TcpStream,
    peer: Peer,
    broker: &Arc<Mutex<Broker<E>>>,
) -> Result<(), String> {
    // Each request's replies go out at once: with Nagle's algorithm, the
    // replies to a request sent right after another waited for the peer's
    // delayed acknowledgement of the first's, 40 ms (`accel.token_rtt_us`,
    // task 1.6 of `add-accelerators`).
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let to = Arc::new(Mutex::new(stream.try_clone().map_err(|e| e.to_string())?));
    let (mut buf, mut chunk) = (Vec::new(), vec![0; 64 << 10]);
    loop {
        match Request::decode(&buf) {
            Ok((header, request, used)) => {
                buf.drain(..used);
                let asked = Asked {
                    from: peer,
                    to: Some(Arc::clone(&to)),
                    header,
                };
                let step = locked(broker).request(asked, request, used);
                carry_out(broker, step);
            }
            Err(frame::Error::Short) => {
                let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    return if buf.is_empty() {
                        Ok(())
                    } else {
                        Err("ended inside a frame".into())
                    };
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) => return Err(format!("bad frame: {e:?}")),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod calls;
#[cfg(test)]
mod tests;
