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
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What runs a broker's sessions.
pub trait Engine: Send {
    /// The fingerprint of the model it serves.
    fn model(&self) -> Fingerprint;
    /// Device bytes the keys and values of one token take.
    fn kv_bytes(&self) -> u64;
    /// Opens an empty session for `owner`.
    fn open(&mut self, owner: Owner) -> Result<u32, Failure>;
    /// Appends `tokens` to a session's context; the device time it took,
    /// in microseconds.
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure>;
    /// A turn: appends `tokens` to the context, generates after them and
    /// appends what it generated; the generated tokens and the device time.
    /// One that fails leaves the context as it was.
    fn generate(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
    ) -> Result<(Vec<u32>, u64), Failure>;
    /// Ends a session.
    fn close(&mut self, session: u32) -> Result<(), Failure>;
    /// Forks a session (design D6): a new session with the same context,
    /// and the tokens computed again to make it.
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure>;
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
    fn generate(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let out = self.0.turn(session, tokens, params.max).map_err(failure)?;
        Ok((out, tokens.len() as u64 + u64::from(params.max)))
    }
    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.0.close(session).map_err(failure)
    }
    /// Through export and import (design D6's fallback): the source's KV
    /// records restored into a new session, nothing prefilled again.
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure> {
        let kv = self.0.kv(session).map_err(failure)?;
        let copy = self.0.restore(fake_model(), &kv).map_err(failure)?;
        Ok((copy, 0))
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
    fn open(&mut self, owner: Owner) -> Result<u32, Failure> {
        (**self).open(owner)
    }
    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        (**self).append(session, tokens)
    }
    fn generate(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
    ) -> Result<(Vec<u32>, u64), Failure> {
        (**self).generate(session, tokens, params)
    }
    fn close(&mut self, session: u32) -> Result<(), Failure> {
        (**self).close(session)
    }
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure> {
        (**self).fork(session)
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
    domain: u32,
    rights: Rights,
    budget: Budget,
    /// Tokens in its context.
    len: u64,
}

/// Whose a session is, as an engine sees it: a domain of one boot of one
/// VM. Prompt caches are never shared between two (design D4 of
/// `authenticate-broker-link`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// The broker's sessions on its engines, each `Open` sent to the engine
/// whose model it names (design D8 of `add-accelerators`): a kernel has
/// one broker, which may serve a local model and hosted ones.
#[derive(Debug)]
pub struct Broker<E> {
    pub engines: Vec<E>,
    sessions: HashMap<u32, Session>,
    /// The broker's number for the next session.
    next: u32,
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
        }
    }

    /// Closes the sessions of `connection`, which ended.
    fn gone(&mut self, connection: u64) {
        let engines = &mut self.engines;
        self.sessions.retain(|_, s| {
            let kept = s.connection != connection;
            if !kept {
                let _ = engines[s.engine].close(s.inner);
            }
            kept
        });
    }

    /// The replies to `request`, which `peer` sent for `header.domain`.
    pub fn handle(&mut self, peer: Peer, header: Header, request: Request) -> Vec<Reply> {
        let session = match &request {
            Request::Open { .. } | Request::Hello { .. } | Request::Prove { .. } => 0,
            Request::Append { session, .. }
            | Request::Generate { session, .. }
            | Request::Close { session }
            | Request::Fork { session }
            | Request::Export { session }
            | Request::Import { session, .. } => *session,
        };
        match self.run(peer, header.domain, request) {
            Ok(replies) => replies,
            Err((failure, engine)) => {
                if failure == Failure::DeviceLost {
                    // The engine's sessions went with its device.
                    self.sessions.retain(|_, s| Some(s.engine) != engine);
                }
                vec![Reply::Failed { session, failure }]
            }
        }
    }

    /// A number for a new session on `engine`.
    fn number(&mut self, s: Session) -> u32 {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.sessions.insert(id, s);
        id
    }

    /// The replies, or the failure and the engine it came from.
    #[allow(clippy::type_complexity, reason = "one private helper")]
    fn run(
        &mut self,
        peer: Peer,
        domain: u32,
        request: Request,
    ) -> Result<Vec<Reply>, (Failure, Option<usize>)> {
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
            let inner = self.engines[engine]
                .open(Owner {
                    boot: peer.boot,
                    domain,
                })
                .map_err(|f| (f, Some(engine)))?;
            let session = self.number(Session {
                engine,
                inner,
                connection: peer.connection,
                domain,
                rights,
                budget,
                len: 0,
            });
            return Ok(vec![Reply::Opened { session }]);
        }
        let id = match &request {
            Request::Append { session, .. }
            | Request::Generate { session, .. }
            | Request::Close { session }
            | Request::Fork { session }
            | Request::Export { session }
            | Request::Import { session, .. } => *session,
            Request::Open { .. } | Request::Hello { .. } | Request::Prove { .. } => {
                return Err((Failure::Refused, None));
            }
        };
        let held = *self
            .sessions
            .get(&id)
            .filter(|s| s.connection == peer.connection && s.domain == domain)
            .ok_or((Failure::NoSession, None))?;
        let on = |f| (f, Some(held.engine));
        let engine = &mut self.engines[held.engine];
        let kv_bytes = engine.kv_bytes();
        let room = |more: u64| {
            let mem = (held.len + more).saturating_mul(kv_bytes);
            if mem > held.budget.mem {
                Err(on(Failure::OverBudget))
            } else {
                Ok(())
            }
        };
        if !matches!(request, Request::Close { .. }) && !held.rights.contains(Rights::INFER) {
            return Err(on(Failure::Refused));
        }
        let (mut replies, time_us) = match request {
            Request::Append { tokens, .. } => {
                room(tokens.len() as u64)?;
                let time = engine.append(held.inner, &tokens).map_err(on)?;
                self.grow(id, tokens.len());
                (Vec::new(), time)
            }
            Request::Generate { tokens, params, .. } => {
                room(tokens.len() as u64 + u64::from(params.max))?;
                let (out, time) = engine.generate(held.inner, &tokens, params).map_err(on)?;
                self.grow(id, tokens.len() + out.len());
                let done = Reply::Tokens {
                    session: id,
                    done: true,
                    tokens: out,
                };
                (vec![done], time)
            }
            Request::Import { block, .. } => {
                // A block of the session's model that follows its context.
                let block = KvBlock::decode(&block).map_err(|_| on(Failure::Refused))?;
                if block.model != engine.model() || u64::from(block.first) != held.len {
                    return Err(on(Failure::Refused));
                }
                room(block.tokens.len() as u64)?;
                let time = engine.import(held.inner, &block).map_err(on)?;
                self.grow(id, block.tokens.len());
                (Vec::new(), time)
            }
            Request::Export { .. } => {
                let block = engine.export(held.inner).map_err(on)?;
                let blocks = frame::export_blocks(&block).ok_or(on(Failure::Refused))?;
                let last = blocks.len() - 1;
                return Ok(blocks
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
                    .collect());
            }
            Request::Fork { .. } => {
                // The copy has the source's context, rights and budget.
                let (inner, prefilled) = engine.fork(held.inner).map_err(on)?;
                let session = self.number(Session { inner, ..held });
                return Ok(vec![Reply::Forked { session, prefilled }]);
            }
            Request::Hello { .. } | Request::Prove { .. } => return Err(on(Failure::Refused)),
            Request::Close { .. } | Request::Open { .. } => {
                engine.close(held.inner).map_err(on)?;
                self.sessions.remove(&id);
                return Ok(vec![Reply::Closed { session: id }]);
            }
        };
        let len = self.sessions.get(&id).map_or(0, |s| s.len);
        replies.push(Reply::Charge {
            session: id,
            mem: len * kv_bytes,
            time_us,
        });
        Ok(replies)
    }

    fn grow(&mut self, id: u32, tokens: usize) {
        if let Some(s) = self.sessions.get_mut(&id) {
            s.len += tokens as u64;
        }
    }
}

/// Serves the broker on `listen` until the process ends, to the kernels
/// that prove they hold `key`: each connection on a thread of its own,
/// frames answered in order. It prints one line per engine, `broker: model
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
                let served = connection(stream, peer, &broker);
                if let Ok(mut b) = broker.lock() {
                    b.gone(number);
                }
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
fn connection<E: Engine>(
    mut stream: TcpStream,
    peer: Peer,
    broker: &Mutex<Broker<E>>,
) -> Result<(), String> {
    // Each request's replies go out at once: with Nagle's algorithm, the
    // replies to a request sent right after another waited for the peer's
    // delayed acknowledgement of the first's, 40 ms (`accel.token_rtt_us`,
    // task 1.6 of `add-accelerators`).
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let (mut buf, mut chunk) = (Vec::new(), vec![0; 64 << 10]);
    loop {
        match Request::decode(&buf) {
            Ok((header, request, used)) => {
                buf.drain(..used);
                let replies = broker
                    .lock()
                    .map_err(|_| "broker poisoned")?
                    .handle(peer, header, request);
                let mut out = Vec::new();
                for reply in replies {
                    reply.encode(header, &mut out);
                }
                stream.write_all(&out).map_err(|e| e.to_string())?;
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
mod tests;
