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
use super::{Engine, Owner, http};
use rhizo_accel::Fingerprint;
use rhizo_accel::frame::{Failure, Params};
use serde_json::json;
use std::collections::HashMap;

/// A `llama-server` serving [`Model`].
#[derive(Debug)]
pub struct Llama {
    /// `host:port` of the server.
    address: String,
    model: Model,
    sessions: HashMap<u32, (Owner, Vec<u32>)>,
    slots: Vec<Slot>,
    /// The server is the one [`check`] saw, as far as its answers tell.
    checked: bool,
    next: u32,
    prefilled: u64,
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
/// at least half of what it holds, the one that shares most, or the one
/// unused for longest.
fn pick(slots: &[Slot], owner: Owner, context: &[u32]) -> usize {
    let shared = |s: &Slot| shared(s, context);
    let own = |s: &Slot| s.owner == Some(owner) && 2 * shared(s) >= s.tokens.len();
    let all = || slots.iter().enumerate();
    let kept = all().filter(|(_, s)| own(s)).max_by_key(|(_, s)| shared(s));
    let oldest = || all().min_by_key(|(_, s)| s.used);
    kept.or_else(oldest).map_or(0, |(i, _)| i)
}

impl Llama {
    /// The engine for the server at `url` (`http://host:port`), which
    /// serves `model`. It must be up, and pass [`check`].
    pub fn new(url: &str, model: Model) -> Result<Self, String> {
        let address = http::address(url)?;
        let slots = check(&address)?;
        Ok(Self {
            address,
            model,
            sessions: HashMap::new(),
            slots: vec![Slot::default(); slots],
            checked: true,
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

/// Tokens of each prompt [`check`] tries the server with.
const PROBE: usize = 32;

/// The slots of the server at `address`. Refused unless its answers show
/// that a slot reuses its own tokens only: a prompt it computed is computed
/// again once another took its place, in that slot and in another; and it
/// drafts no tokens, as some ways to do it keep one table for all slots.
fn check(address: &str) -> Result<usize, String> {
    let no = |e| format!("http://{address}: no answer of a llama-server ({e:?})");
    let props = http::get(address, "/props").map_err(no)?;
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
        let done = complete(address, *slot, prompt, probe, true).map_err(no)?;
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

/// Has the server at `address` go on from `prompt` in slot `slot`, from
/// what that holds if `cached`.
fn complete(
    address: &str,
    slot: usize,
    prompt: &[u32],
    params: Params,
    cached: bool,
) -> Result<Completion, http::Error> {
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
    let reply = http::post(address, "/completion", None, &body)?;
    let timings = &reply["timings"];
    let ms = timings["prompt_ms"].as_f64().unwrap_or(0.0)
        + timings["predicted_ms"].as_f64().unwrap_or(0.0);
    let tokens = reply["tokens"].as_array().and_then(|tokens| {
        let id = |t: &serde_json::Value| t.as_u64().and_then(|t| u32::try_from(t).ok());
        tokens.iter().map(id).collect()
    });
    tokens
        .zip(timings["prompt_n"].as_u64())
        .map(|(tokens, prefilled)| Completion {
            tokens,
            prefilled,
            drafts: reply["generation_settings"]["speculative.types"] != "none",
            time_us: (ms * 1000.0) as u64,
        })
        .ok_or(http::Error::NoAnswer)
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

    fn generate(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let session = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        let (owner, mut context) = session.clone();
        context.extend_from_slice(tokens);
        if context.is_empty() {
            return Err(Failure::Refused);
        }
        if !self.checked {
            let slots = check(&self.address).map_err(|e| {
                eprintln!("broker: {e}");
                Failure::DeviceLost
            })?;
            (self.slots, self.checked) = (vec![Slot::default(); slots], true);
        }
        let i = pick(&self.slots, owner, &context);
        let used = self.slots.iter().map(|s| s.used).max().unwrap_or(0) + 1;
        let held = std::mem::take(&mut self.slots[i]);
        let keeps = match held.owner == Some(owner) {
            true => shared(&held, &context),
            false => 0,
        };
        let done =
            complete(&self.address, i, &context, params, keeps > 0).map_err(|e| match e {
                http::Error::Status(400..=499) => Failure::Refused,
                _ => {
                    self.checked = false;
                    Failure::DeviceLost
                }
            })?;
        // Less than the slot lacked, or all with the slot's tokens whole
        // before it, or drafts: another server may have taken the place of
        // the one checked, with other options.
        let (computed, all) = (done.prefilled, context.len() as u64);
        let lost = keeps > 1 && keeps == held.tokens.len() && computed == all;
        self.checked = computed >= all - keeps as u64 && !lost && !done.drafts;
        self.prefilled += done.prefilled;
        context.extend_from_slice(&done.tokens);
        self.slots[i] = Slot {
            owner: Some(owner),
            tokens: context.clone(),
            used,
        };
        session.1 = context;
        Ok((done.tokens, done.time_us))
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
    fn fork(&mut self, session: u32) -> Result<(u32, u64), Failure> {
        let context = self
            .sessions
            .get(&session)
            .ok_or(Failure::NoSession)?
            .clone();
        let id = self.next;
        self.next += 1;
        self.sessions.insert(id, context);
        Ok((id, 0))
    }
}

#[cfg(test)]
mod tests {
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

    fn model() -> Model {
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
    struct State {
        /// It keeps every prompt in RAM.
        ram: bool,
        /// How it drafts tokens.
        draft: &'static str,
        slots: Vec<Vec<u64>>,
        kept: Vec<Vec<u64>>,
        /// The slot and `cache_prompt` of each completion.
        asked: Vec<(u64, bool)>,
        /// It answers completions with this status.
        status: u16,
    }

    struct Server {
        url: String,
        state: Arc<Mutex<State>>,
    }

    impl Server {
        /// One with `slots` slots: it answers 9 to everything, and computes
        /// what its slot, or RAM, does not hold.
        fn start(slots: usize) -> Self {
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

    /// A turn of `owner` with `prompt` in a session of its own: the tokens
    /// computed for it.
    fn turn(llama: &mut Llama, owner: Owner, prompt: &[u32]) -> Result<u64, Failure> {
        let s = llama.open(owner).unwrap();
        let before = llama.prefilled();
        llama.generate(s, prompt, ONE)?;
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
        for (ram, next) in [(true, Err(Failure::DeviceLost)), (false, Ok(20))] {
            for fails in [true, false] {
                let server = Server::start(2);
                let mut llama = server.engine();
                assert_eq!(turn(&mut llama, A, &PROMPT), Ok(20));
                let s = llama.open(A).unwrap();
                llama.generate(s, &PROMPT, ONE).unwrap();
                server.restart(ram);
                if fails {
                    server.state().status = 503;
                    assert_eq!(llama.generate(s, &[6], ONE), Err(Failure::DeviceLost));
                    server.state().status = 200;
                } else {
                    llama.generate(s, &[6], ONE).unwrap();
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
        llama.generate(s, &PROMPT, ONE).unwrap();
        server.restart(true);
        // What A sends next, sent by B before.
        let next = [&PROMPT[..], &[9, 6, 6, 6]].concat();
        assert_eq!(turn(&mut llama, B, &next), Ok(24));
        let before = llama.prefilled();
        llama.generate(s, &[6, 6, 6], ONE).unwrap();
        assert_eq!(llama.prefilled() - before, 1, "from RAM");
        assert_eq!(llama.generate(s, &[6], ONE), Err(Failure::DeviceLost));
    }

    /// One that drafts tokens is found out by any of its answers.
    #[test]
    fn accel_llama_checks_a_server_that_starts_to_draft() {
        let server = Server::start(1);
        let mut llama = server.engine();
        server.restart(false);
        server.state().draft = "none,ngram-mod";
        assert_eq!(turn(&mut llama, A, &PROMPT), Ok(20));
        assert_eq!(turn(&mut llama, B, &PROMPT), Err(Failure::DeviceLost));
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
