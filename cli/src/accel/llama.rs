//! The `llama` engine: a `llama-server` (llama.cpp, MIT; a separate
//! program, never linked) reached over HTTP on the host. The broker keeps
//! each session's tokens; `Generate` sends the whole context to a slot of
//! the server, which computes only what the slot does not hold, and
//! reports how many tokens it prefilled (`timings.prompt_n`).
//!
//! A slot that held another owner's tokens is asked to compute the whole
//! context (`cache_prompt` false), so the time of an answer tells no domain
//! what another one sent (design D4 of `authenticate-broker-link`). The
//! server may reuse prompts by other ways, whichever slot is named, its
//! cache in RAM the first: [`check`] refuses one that does.

use super::gguf::Model;
use super::{Answer, Call, Engine, Owner, Turn, http, locked};
use rhizo_accel::Fingerprint;
use rhizo_accel::frame::{Failure, Params, Request};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A `llama-server` serving [`Model`].
#[derive(Debug)]
pub struct Llama {
    /// Held by the one call in flight.
    server: Arc<Mutex<Server>>,
    model: Model,
    sessions: HashMap<u32, (Owner, Vec<u32>)>,
    next: u32,
    prefilled: u64,
}

/// What a call needs of the server.
#[derive(Debug)]
struct Server {
    /// Its `host:port`.
    address: String,
    slots: Vec<Slot>,
    /// It is the one [`check`] saw, as far as its answers tell.
    checked: bool,
}

/// A slot of the server.
#[derive(Debug, Clone, Default)]
struct Slot {
    /// Whose tokens it holds; `None` before its first use and after a
    /// failed request, when they may be anybody's.
    owner: Option<Owner>,
    tokens: Vec<u32>,
    /// When it was last used, in requests.
    used: u64,
}

/// Tokens `slot` holds that `context` starts with.
fn shared(slot: &Slot, context: &[u32]) -> usize {
    let same = slot.tokens.iter().zip(context);
    same.take_while(|(a, b)| a == b).count()
}

/// The slot for a request of `owner` with `context`: its own that keeps
/// at least half of what it holds, the one that shares most. If it has
/// none, the one unused for longest of those nobody in `live` holds; or of
/// its own, if it holds its share of them all; or of who holds more than
/// that.
fn pick(slots: &[Slot], live: &HashSet<Owner>, owner: Owner, context: &[u32]) -> usize {
    let shared = |s: &Slot| shared(s, context);
    let own = |s: &Slot| s.owner == Some(owner) && 2 * shared(s) >= s.tokens.len();
    let all = || slots.iter().enumerate();
    let kept = all().filter(|(_, s)| own(s)).max_by_key(|(_, s)| shared(s));
    if let Some((i, _)) = kept {
        return i;
    }
    let mut holds = HashMap::from([(owner, 0)]);
    for o in slots.iter().filter_map(|s| s.owner) {
        *holds.entry(o).or_default() += 1;
    }
    holds.retain(|o, _| live.contains(o));
    let share = (slots.len() / holds.len().max(1)).max(1);
    let own = holds.get(&owner).is_some_and(|&n| n >= share);
    let rank = |s: &Slot| match s.owner.and_then(|o| Some((o, *holds.get(&o)?))) {
        None => 0,
        Some((o, n)) if (own && o == owner) || (!own && n > share) => 1,
        Some(_) => 2,
    };
    let given = all().min_by_key(|(_, s)| (rank(s), s.used));
    given.map_or(0, |(i, _)| i)
}

impl Llama {
    /// The engine for the server at `url` (`http://host:port`), which
    /// serves `model`. It must be up, and pass [`check`].
    pub fn new(url: &str, model: Model) -> Result<Self, String> {
        let address = http::address(url)?;
        let slots = check(&address, http::in_time())?;
        Ok(Self {
            server: Arc::new(Mutex::new(Server {
                address,
                slots: vec![Slot::default(); slots],
                checked: true,
            })),
            model,
            sessions: HashMap::new(),
            next: 1,
            prefilled: 0,
        })
    }

    /// Tokens the server prefilled for this engine's sessions.
    #[cfg(test)]
    pub fn prefilled(&self) -> u64 {
        self.prefilled
    }
}

impl Server {
    /// Its answer to a turn of `owner`, whose whole context is `context`,
    /// while those in `live` have sessions.
    fn turn(
        &mut self,
        live: &HashSet<Owner>,
        owner: Owner,
        mut context: Vec<u32>,
        params: Params,
    ) -> Answer {
        let until = http::in_time();
        if !self.checked {
            let slots = check(&self.address, until).map_err(|e| {
                eprintln!("broker: {e}");
                http::Error::NoAnswer
            })?;
            self.slots = vec![Slot::default(); slots];
        }
        let i = pick(&self.slots, live, owner, &context);
        let used = self.slots.iter().map(|s| s.used).max().unwrap_or(0) + 1;
        let held = std::mem::take(&mut self.slots[i]);
        let keeps = match held.owner == Some(owner) {
            true => shared(&held, &context),
            false => 0,
        };
        let reply = post(&self.address, i, &context, params, keeps > 0, until);
        // One that refuses the request is still the one checked.
        self.checked = matches!(reply, Err(http::Error::Status(400..=499)));
        let reply = reply?;
        let done = Completion::read(&reply).ok_or(http::Error::NoAnswer)?;
        // Less than the slot lacked, or all with the slot's tokens whole
        // before it, or drafts: another server may have taken the place of
        // the one checked, with other options.
        let (computed, all) = (done.prefilled, context.len() as u64);
        let lost = keeps > 1 && keeps == held.tokens.len() && computed == all;
        self.checked = computed >= all - keeps as u64 && !lost && !done.drafts;
        context.extend_from_slice(&done.tokens);
        self.slots[i] = Slot {
            owner: Some(owner),
            tokens: context,
            used,
        };
        Ok(reply)
    }
}

/// Tokens of each prompt [`check`] tries the server with.
const PROBE: usize = 32;

/// The slots of the server at `address`. Refused unless its answers show
/// that a slot reuses its own tokens only: a prompt it computed is computed
/// again once another took its place, in that slot and in another; and it
/// drafts no tokens, as some ways to do it keep one table for all slots.
fn check(address: &str, until: Instant) -> Result<usize, String> {
    let no = |e| format!("http://{address}: no answer of a llama-server ({e:?})");
    let props = http::get(address, "/props", until).map_err(no)?;
    let slots = props["total_slots"].as_u64();
    let slots = slots.filter(|n| (1..=1024).contains(n));
    let slots = slots.ok_or_else(|| format!("http://{address}: it names no slots"))? as usize;
    let [one, two] = [3, 4].map(|t| vec![t; PROBE]);
    let both = [&one[..], &two].concat();
    let probe = Params {
        max: 1,
        temperature: 0,
        seed: 0,
    };
    // `both` starts with `one`, which slot 0 left for `two`. Then slot 1
    // holds `both` as slot 0 is asked for it.
    let other = 1 % slots;
    let tried = [
        (other, &two),
        (0, &one),
        (0, &two),
        (other, &both),
        (0, &both),
    ];
    for (slot, prompt) in &tried[..if slots > 1 { 5 } else { 4 }] {
        let reply = post(address, *slot, prompt, probe, true, until).map_err(no)?;
        let done = Completion::read(&reply).ok_or_else(|| no(http::Error::NoAnswer))?;
        if done.drafts {
            return Err(format!(
                "http://{address}: this llama-server drafts tokens, perhaps from what other \
                 domains sent: start it with `--spec-type none`"
            ));
        }
        if prompt.len() > PROBE && done.prefilled < prompt.len() as u64 {
            return Err(format!(
                "http://{address}: this llama-server reuses prompts across its slots, where \
                 one domain could tell what another sent: start it with `--cache-ram 0`"
            ));
        }
    }
    Ok(slots)
}

/// What the server answers to a request.
struct Completion {
    tokens: Vec<u32>,
    /// Tokens of the prompt it computed.
    prefilled: u64,
    /// The server drafts tokens (speculative decoding), or does not say.
    drafts: bool,
    time_us: u64,
}

impl Completion {
    /// What `reply` says, if it is one of a llama-server.
    fn read(reply: &Value) -> Option<Self> {
        let timings = &reply["timings"];
        let ms = timings["prompt_ms"].as_f64().unwrap_or(0.0)
            + timings["predicted_ms"].as_f64().unwrap_or(0.0);
        let id = |t: &Value| t.as_u64().and_then(|t| u32::try_from(t).ok());
        let tokens = reply["tokens"].as_array()?.iter().map(id);
        Some(Self {
            tokens: tokens.collect::<Option<_>>()?,
            prefilled: timings["prompt_n"].as_u64()?,
            drafts: reply["generation_settings"]["speculative.types"] != "none",
            time_us: (ms * 1000.0) as u64,
        })
    }
}

/// Has the server at `address` go on from `prompt` in slot `slot`, from
/// what that holds if `cached`.
fn post(
    address: &str,
    slot: usize,
    prompt: &[u32],
    params: Params,
    cached: bool,
    until: Instant,
) -> Answer {
    let body = json!({
        "prompt": prompt,
        "n_predict": params.max,
        "temperature": f64::from(params.temperature) / 1000.0,
        "seed": params.seed,
        "id_slot": slot,
        "cache_prompt": cached,
        "n_cache_reuse": 0,
        "return_tokens": true,
    });
    http::post(address, "/completion", None, &body, until)
}

impl Engine for Llama {
    fn model(&self) -> Fingerprint {
        self.model.fingerprint
    }

    fn kv_bytes(&self) -> u64 {
        self.model.kv_bytes()
    }

    fn open(&mut self, owner: Owner) -> Result<u32, Failure> {
        let id = self.next;
        self.next += 1;
        self.sessions.insert(id, (owner, Vec::new()));
        Ok(id)
    }

    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        let (_, context) = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        context.extend_from_slice(tokens);
        Ok(0)
    }

    fn generate(&mut self, session: u32, tokens: &[u32], params: Params) -> Result<Turn, Failure> {
        let (owner, context) = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        let (owner, context) = (*owner, [context, tokens].concat());
        if context.is_empty() {
            return Err(Failure::Refused);
        }
        let live: HashSet<Owner> = self.sessions.values().map(|s| s.0).collect();
        let server = Arc::clone(&self.server);
        Ok(Turn::Call(Box::new(move || {
            locked(&server).turn(&live, owner, context, params)
        })))
    }

    /// The server's failure ends no session: their contexts are here.
    fn answered(
        &mut self,
        session: u32,
        tokens: &[u32],
        _params: Params,
        answer: Answer,
        _time_us: u64,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let reply = answer.map_err(|e| match e {
            http::Error::Status(400..=499) => Failure::Refused,
            _ => Failure::Unavailable,
        })?;
        let done = Completion::read(&reply).ok_or(Failure::Unavailable)?;
        let (_, context) = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        context.extend_from_slice(tokens);
        context.extend_from_slice(&done.tokens);
        self.prefilled += done.prefilled;
        Ok((done.tokens, done.time_us))
    }

    fn calls(&self, _session: u32, request: &Request) -> bool {
        matches!(request, Request::Generate { .. })
    }

    /// Its server is one device.
    fn one_call(&self) -> bool {
        true
    }

    fn close(&mut self, session: u32) -> Result<(), Failure> {
        self.sessions
            .remove(&session)
            .map(|_| ())
            .ok_or(Failure::NoSession)
    }

    /// The copy's context is the source's tokens: the slot that holds
    /// their KV serves the copy's next request too, as a sequence copy
    /// would, computing only what follows.
    fn fork(&mut self, session: u32) -> Result<(u32, u64, Option<Call>), Failure> {
        let context = self
            .sessions
            .get(&session)
            .ok_or(Failure::NoSession)?
            .clone();
        let id = self.next;
        self.next += 1;
        self.sessions.insert(id, context);
        Ok((id, 0, None))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex, MutexGuard};

    const A: Owner = Owner {
        boot: [1; 16],
        domain: 1,
    };
    const B: Owner = Owner {
        boot: [1; 16],
        domain: 2,
    };
    const ONE: Params = Params {
        max: 1,
        temperature: 0,
        seed: 0,
    };
    const PROMPT: [u32; 20] = [5; 20];

    pub fn model() -> Model {
        Model {
            fingerprint: [0; 32],
            layout: rhizo_accel::Layout {
                layers: 1,
                kv_heads: 1,
                head_dim: 1,
                dtype: rhizo_accel::Dtype::F16,
                rope_theta: 0,
            },
        }
    }

    /// What a stand-in for `llama-server` holds and was asked for.
    pub struct State {
        /// It keeps every prompt in RAM.
        ram: bool,
        /// How it drafts tokens.
        draft: &'static str,
        slots: Vec<Vec<u64>>,
        kept: Vec<Vec<u64>>,
        /// The slot and `cache_prompt` of each completion.
        asked: Vec<(u64, bool)>,
        /// It answers completions with this status.
        pub status: u16,
    }

    pub struct Server {
        pub url: String,
        pub state: Arc<Mutex<State>>,
    }

    impl Server {
        /// One with `slots` slots: it answers 9 to everything, and computes
        /// what its slot, or RAM, does not hold.
        pub fn start(slots: usize) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let state = Arc::new(Mutex::new(State {
                ram: false,
                draft: "none",
                slots: vec![Vec::new(); slots],
                kept: Vec::new(),
                asked: Vec::new(),
                status: 200,
            }));
            let served = Arc::clone(&state);
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let (head, body) = request(&mut stream);
                    let mut state = served.lock().unwrap();
                    let (status, reply) = match head.starts_with("GET /props ") {
                        true => (200, json!({ "total_slots": state.slots.len() })),
                        false => (state.status, state.complete(&body)),
                    };
                    let reply = reply.to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} S\r\nContent-Length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                }
            });
            Self { url, state }
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap()
        }

        fn engine(&self) -> Llama {
            Llama::new(&self.url, model()).unwrap()
        }

        /// Another server takes its place on the same port, one that keeps
        /// prompts in RAM if `ram`.
        fn restart(&self, ram: bool) {
            let mut state = self.state();
            state.slots.iter_mut().for_each(Vec::clear);
            state.kept.clear();
            state.ram = ram;
        }
    }

    impl State {
        fn complete(&mut self, body: &[u8]) -> serde_json::Value {
            let body: serde_json::Value = serde_json::from_slice(body).unwrap();
            let prompt = body["prompt"].as_array().unwrap().iter();
            let mut prompt: Vec<u64> = prompt.map(|t| t.as_u64().unwrap()).collect();
            let slot = body["id_slot"].as_u64().unwrap();
            let cached = body["cache_prompt"].as_bool().unwrap();
            self.asked.push((slot, cached));
            let slot = &mut self.slots[slot as usize];
            let ram = self.kept.iter().filter(|_| self.ram);
            let shared = ram.chain([&*slot]).map(|held| {
                let same = held.iter().zip(&prompt).take_while(|(a, b)| a == b);
                same.count()
            });
            let shared = shared.max().unwrap().min(prompt.len() - 1);
            let computed = prompt.len() - if cached { shared } else { 0 };
            self.kept.push(prompt.clone());
            prompt.push(9);
            *slot = prompt;
            json!({
                "tokens": [9],
                "generation_settings": { "speculative.types": self.draft },
                "timings": { "prompt_n": computed, "prompt_ms": 1.0 },
            })
        }
    }

    /// The head and the body of the request `stream` sends.
    fn request(stream: &mut TcpStream) -> (String, Vec<u8>) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            stream.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head.split("Content-Length: ").nth(1);
        let length = length.map_or(0, |l| l.split("\r\n").next().unwrap().parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (head, body)
    }

    /// A turn of session `s`, its call made here.
    fn generate(llama: &mut Llama, s: u32, tokens: &[u32]) -> Result<Vec<u32>, Failure> {
        let Turn::Call(call) = llama.generate(s, tokens, ONE)? else {
            panic!("no call");
        };
        Ok(llama.answered(s, tokens, ONE, call(), 0)?.0)
    }

    /// A turn of `owner` with `prompt` in a session of its own: the tokens
    /// computed for it.
    fn turn(llama: &mut Llama, owner: Owner, prompt: &[u32]) -> Result<u64, Failure> {
        let s = llama.open(owner).unwrap();
        let before = llama.prefilled();
        generate(llama, s, prompt)?;
        Ok(llama.prefilled() - before)
    }

    /// Spec `accelerators`, "A slot changes hands": on one slot, a domain
    /// computes a prompt another one just sent, all of it.
    #[test]
    fn accel_llama_a_slot_that_changes_hands_starts_over() {
        let server = Server::start(1);
        let mut llama = server.engine();
        let computed = [A, A, B, B, A].map(|o| turn(&mut llama, o, &PROMPT).unwrap());
        assert_eq!(computed, [20, 1, 20, 1, 20]);
        // The same domain of another boot is another owner.
        let other = Owner { boot: [2; 16], ..A };
        assert_eq!(turn(&mut llama, other, &PROMPT), Ok(20));
    }

    /// Design D4: with a slot each, domains that take turns keep theirs.
    #[test]
    fn accel_llama_domains_keep_their_slots() {
        let server = Server::start(2);
        let mut llama = server.engine();
        turn(&mut llama, A, &PROMPT).unwrap();
        turn(&mut llama, B, &PROMPT).unwrap();
        server.state().asked.clear();
        for _ in 0..3 {
            assert_eq!(turn(&mut llama, A, &PROMPT), Ok(1));
            assert_eq!(turn(&mut llama, B, &PROMPT), Ok(1));
        }
        let asked = server.state().asked.clone();
        assert!(asked.iter().all(|a| a.1));
        assert_ne!(asked[0].0, asked[1].0, "a slot each");
        assert!(asked.chunks(2).all(|c| c == &asked[..2]));
    }

    /// `n` contexts with nothing in common, from the `first` on.
    fn prompts(first: u32, n: u32) -> Vec<[u32; 20]> {
        (first..first + n).map(|t| [t; 20]).collect()
    }

    /// Spec `accelerators`, "More contexts than slots": the other domain
    /// computes only what is new, and once a third one comes each keeps one.
    #[test]
    fn accel_llama_a_domain_takes_its_share_of_the_slots() {
        let server = Server::start(4);
        let mut llama = server.engine();
        let many = prompts(10, 6);
        for p in &many {
            assert_eq!(turn(&mut llama, A, p), Ok(20));
        }
        let own = prompts(50, 2);
        assert_eq!(turn(&mut llama, B, &own[0]), Ok(20));
        assert_eq!(turn(&mut llama, B, &own[1]), Ok(20));
        for _ in 0..3 {
            for p in &many {
                turn(&mut llama, A, p).unwrap();
            }
            for p in &own {
                assert_eq!(turn(&mut llama, B, p), Ok(1));
            }
        }
        // Of four slots, the share of three domains is one.
        let c = Owner { domain: 3, ..A };
        for (owner, prompt) in [(c, [70; 20]), (B, own[1]), (A, many[0])] {
            turn(&mut llama, owner, &prompt).unwrap();
        }
        for p in &many {
            turn(&mut llama, A, p).unwrap();
        }
        assert_eq!(turn(&mut llama, c, &[70; 20]), Ok(1));
        assert_eq!(turn(&mut llama, B, &own[1]), Ok(1));
    }

    /// Spec `accelerators`, "One more domain": the slot unused for longest
    /// is of a domain with no other, and stays with it.
    #[test]
    fn accel_llama_a_new_domain_takes_from_who_has_most() {
        let server = Server::start(4);
        let mut llama = server.engine();
        turn(&mut llama, B, &PROMPT).unwrap();
        for p in prompts(10, 3) {
            turn(&mut llama, A, &p).unwrap();
        }
        let c = Owner { domain: 3, ..A };
        assert_eq!(turn(&mut llama, c, &PROMPT), Ok(20));
        assert_eq!(turn(&mut llama, B, &PROMPT), Ok(1));
    }

    /// Spec `accelerators`, "Alone on the server": every slot is its own,
    /// with the slots of domains whose sessions ended.
    #[test]
    fn accel_llama_a_domain_alone_uses_every_slot() {
        let server = Server::start(4);
        let mut llama = server.engine();
        let gone: Vec<u32> = [B, Owner { domain: 3, ..A }]
            .map(|o| llama.open(o).unwrap())
            .into();
        for (s, p) in gone.iter().zip(prompts(50, 2)) {
            generate(&mut llama, *s, &p).unwrap();
        }
        for s in gone {
            llama.close(s).unwrap();
        }
        let four = prompts(10, 4);
        for computed in [20, 1, 1] {
            for p in &four {
                assert_eq!(turn(&mut llama, A, p), Ok(computed));
            }
        }
    }

    /// Spec `accelerators`, "A server that shares prompts".
    #[test]
    fn accel_llama_refuses_a_server_that_shares_prompts() {
        for slots in [1, 2] {
            let server = Server::start(slots);
            server.state().ram = true;
            let refused = Llama::new(&server.url, model()).expect_err("refused");
            assert!(refused.contains("--cache-ram 0"), "{refused}");
        }
        let server = Server::start(1);
        server.state().draft = "ngram-mod";
        let refused = Llama::new(&server.url, model()).expect_err("refused");
        assert!(refused.contains("--spec-type none"), "{refused}");
    }

    /// Spec `accelerators`, "Another server in its place": seen at the
    /// first request that finds its slot empty, or that fails; the next
    /// is refused if the new server shares prompts, and served if not.
    #[test]
    fn accel_llama_checks_a_server_that_was_restarted() {
        for (ram, next) in [(true, Err(Failure::Unavailable)), (false, Ok(20))] {
            for fails in [true, false] {
                let server = Server::start(2);
                let mut llama = server.engine();
                assert_eq!(turn(&mut llama, A, &PROMPT), Ok(20));
                let s = llama.open(A).unwrap();
                generate(&mut llama, s, &PROMPT).unwrap();
                server.restart(ram);
                if fails {
                    server.state().status = 503;
                    assert_eq!(generate(&mut llama, s, &[6]), Err(Failure::Unavailable));
                    server.state().status = 200;
                } else {
                    generate(&mut llama, s, &[6]).unwrap();
                }
                assert_eq!(turn(&mut llama, B, &PROMPT), next, "{ram} {fails}");
            }
        }
    }

    /// Design D4, "What is left": a restart no answer showed yet. A request
    /// answered from RAM shows it, and there is no second one.
    #[test]
    fn accel_llama_checks_a_server_that_computed_too_little() {
        let server = Server::start(2);
        let mut llama = server.engine();
        let s = llama.open(A).unwrap();
        generate(&mut llama, s, &PROMPT).unwrap();
        server.restart(true);
        // What A sends next, sent by B before.
        let next = [&PROMPT[..], &[9, 6, 6, 6]].concat();
        assert_eq!(turn(&mut llama, B, &next), Ok(24));
        let before = llama.prefilled();
        generate(&mut llama, s, &[6, 6, 6]).unwrap();
        assert_eq!(llama.prefilled() - before, 1, "from RAM");
        assert_eq!(generate(&mut llama, s, &[6]), Err(Failure::Unavailable));
    }

    /// One that drafts tokens is found out by any of its answers.
    #[test]
    fn accel_llama_checks_a_server_that_starts_to_draft() {
        let server = Server::start(1);
        let mut llama = server.engine();
        server.restart(false);
        server.state().draft = "none,ngram-mod";
        assert_eq!(turn(&mut llama, A, &PROMPT), Ok(20));
        assert_eq!(turn(&mut llama, B, &PROMPT), Err(Failure::Unavailable));
    }

    /// A slot whose request failed may hold anybody's tokens: its next
    /// request starts over.
    #[test]
    fn accel_llama_a_refused_request_leaves_its_slot_to_nobody() {
        let server = Server::start(1);
        let mut llama = server.engine();
        turn(&mut llama, A, &PROMPT).unwrap();
        server.state().status = 400;
        assert_eq!(turn(&mut llama, A, &PROMPT), Err(Failure::Refused));
        server.state().status = 200;
        assert_eq!(turn(&mut llama, A, &PROMPT), Ok(20));
    }

    #[test]
    fn accel_llama_takes_only_local_http() {
        let https = Llama::new("https://example.com", model());
        assert!(https.err().unwrap().contains("only http://"));
        let server = Server::start(1);
        assert!(Llama::new(&format!("{}/", server.url), model()).is_ok());
    }
}
