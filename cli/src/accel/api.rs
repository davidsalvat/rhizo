//! The `api` engine: the broker as the `model` gateway (design D8 of
//! `add-accelerators`). Sessions on a hosted model go to an
//! OpenAI-compatible `/v1/chat/completions` endpoint, with the API key the
//! broker holds. The key is read from an environment variable on the
//! host, and no frame carries it, so it never enters the VM.
//!
//! A hosted API takes text, not a model's token ids, so a session on a
//! hosted model speaks **byte tokens**: each token is a byte (0 to 255)
//! of UTF-8 text. What a cell appends becomes the user's turn, and what
//! it generates becomes the assistant's turn. Every request carries a
//! provider cache key derived from a secret of this broker and the cell's
//! domain, so two domains never share a provider cache through it.
//!
//! A fork joins its source's fork family (`rhizo_accel::routing`), whose
//! fork points become cache breakpoints: a message ends at each, marked
//! with `cache_control`, so only the shared prefix is written to the
//! provider's cache. The first fork at a new fork point writes it once,
//! with a request of one token, before the copies run: copies sent at
//! once would otherwise each miss and each write it.

use super::{Answer, Call, Engine, Owner, Turn, http};
use crate::audit::sha256;
use rhizo_accel::frame::{Failure, Params, Request};
use rhizo_accel::routing::Routing;
use rhizo_accel::{Dtype, Fingerprint, Layout, preimage};
use serde_json::{Value, json};
use std::collections::HashMap;

/// How long the provider keeps a cached prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// The provider's default (`in_memory`: minutes).
    Short,
    /// The extended lifetime (`24h`).
    Long,
}

impl Lifetime {
    fn name(self) -> &'static str {
        match self {
            Lifetime::Short => "in_memory",
            Lifetime::Long => "24h",
        }
    }
}

/// The fingerprint of hosted model `model` at `url`: no weights the
/// broker can hash, so its name stands for them, with byte tokens and no
/// KV of the broker's.
pub fn hosted_model(url: &str, model: &str) -> Fingerprint {
    let name = sha256(format!("rhizo-hosted/v1\0{url}\0{model}").as_bytes());
    let bytes = sha256(b"rhizo byte tokens");
    let layout = Layout {
        layers: 0,
        kv_heads: 0,
        head_dim: 0,
        dtype: Dtype::F32,
        rope_theta: 0,
    };
    sha256(&preimage(&name, &bytes, &layout))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
struct Session {
    owner: Owner,
    turns: Vec<(Role, Vec<u8>)>,
}

impl Session {
    /// Byte tokens in its context.
    fn len(&self) -> u32 {
        self.turns.iter().map(|t| t.1.len() as u32).sum()
    }

    fn ends_on_user(&self) -> bool {
        matches!(self.turns.last(), Some((Role::User, _)))
    }

    /// Adds `tokens` to the user's turn, or to a new one if a message must
    /// end where the context does: `at_fork`, at a fork point.
    fn say(&mut self, tokens: &[u32], at_fork: bool) -> Result<(), Failure> {
        let bytes: Vec<u8> = tokens
            .iter()
            .map(|&t| u8::try_from(t).map_err(|_| Failure::Refused))
            .collect::<Result<_, _>>()?;
        match self.turns.last_mut() {
            Some((Role::User, text)) if !at_fork => text.extend_from_slice(&bytes),
            _ => self.turns.push((Role::User, bytes)),
        }
        Ok(())
    }
}

/// Calls in flight on one model (design D3 of `broker-provider-calls`).
pub const CALLS_MAX: usize = 64;

/// A hosted model behind an OpenAI-compatible API.
pub struct Api {
    address: String,
    url: String,
    model: String,
    key: String,
    /// Mixed with the owner into the provider's cache key.
    secret: [u8; 32],
    lifetime: Lifetime,
    sessions: HashMap<u32, Session>,
    /// The fork families of the sessions, with their breakpoints.
    routing: Routing,
    next: u32,
    prefilled: u64,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.debug_struct("Api")
            .field("url", &self.url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Api {
    /// The engine for `model` at `url`, with API key `key` and cache-key
    /// secret `secret`.
    pub fn new(
        url: &str,
        model: &str,
        key: String,
        secret: [u8; 32],
        lifetime: Lifetime,
    ) -> Result<Self, String> {
        Ok(Self {
            address: http::address(url)?,
            url: url.to_string(),
            model: model.to_string(),
            key,
            secret,
            lifetime,
            sessions: HashMap::new(),
            routing: Routing::new(1),
            next: 1,
            prefilled: 0,
        })
    }

    /// The provider's cache key for the cells of `owner`: domains count
    /// from 1 at each boot, so the boot is in it too.
    pub fn cache_key(&self, owner: Owner) -> String {
        let mut input = b"rhizo-cache-key/v2".to_vec();
        input.extend_from_slice(&self.secret);
        input.extend_from_slice(&owner.boot);
        input.extend_from_slice(&owner.domain.to_le_bytes());
        super::hex(&sha256(&input))
    }

    /// Input tokens the provider computed, not read from its cache.
    #[cfg(test)]
    pub fn prefilled(&self) -> u64 {
        self.prefilled
    }

    /// How many sessions it holds.
    #[cfg(test)]
    pub fn sessions(&self) -> usize {
        self.sessions.len()
    }

    /// Whether `s`, the engine's `session`, ends at a fork point.
    fn at_fork(&self, session: u32, s: &Session) -> bool {
        (self.routing.breakpoints(s.owner.domain, session)).contains(&s.len())
    }

    /// The call for the assistant's answer to `s`, a context of `session`,
    /// which must end on the user's turn. Each message ending at a fork
    /// point of the session's family is a cache breakpoint.
    fn complete(&self, session: u32, s: &Session, params: Params) -> Result<Call, Failure> {
        if !s.ends_on_user() {
            return Err(Failure::Refused);
        }
        let breakpoints = self.routing.breakpoints(s.owner.domain, session);
        let mut end = 0;
        let messages: Vec<Value> = s
            .turns
            .iter()
            .map(|(role, text)| {
                let role = match role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                end += text.len() as u32;
                let mut m = json!({"role": role, "content": String::from_utf8_lossy(text)});
                if breakpoints.contains(&end) {
                    m["cache_control"] = json!({"type": "ephemeral"});
                }
                m
            })
            .collect();
        let body = json!({
            "model": self.model,
            "messages": messages,
            "max_tokens": params.max,
            "temperature": f64::from(params.temperature) / 1000.0,
            "seed": params.seed,
            "prompt_cache_key": self.cache_key(s.owner),
            "prompt_cache_retention": self.lifetime.name(),
        });
        let (address, key) = (self.address.clone(), self.key.clone());
        Ok(Box::new(move || {
            http::post(&address, "/v1/chat/completions", Some(&key), &body)
        }))
    }

    /// Counts the input tokens the provider computed for `reply`, and
    /// returns them.
    fn count(&mut self, reply: &Value) -> u64 {
        let usage = &reply["usage"];
        let input = usage["prompt_tokens"].as_u64().unwrap_or(0);
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
        let computed = input.saturating_sub(cached);
        self.prefilled += computed;
        computed
    }
}

/// The API key in environment variable `var`.
pub fn key_from_env(var: &str) -> Result<String, String> {
    match std::env::var(var) {
        Ok(key) if !key.is_empty() => Ok(key),
        _ => Err(format!("the API key variable {var} is not set")),
    }
}

/// 32 bytes from the host's random source.
pub fn secret() -> Result<[u8; 32], String> {
    use std::io::Read;
    let mut out = [0; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut out))
        .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
    Ok(out)
}

impl Engine for Api {
    fn model(&self) -> Fingerprint {
        hosted_model(&self.url, &self.model)
    }

    fn kv_bytes(&self) -> u64 {
        0
    }

    fn open(&mut self, owner: Owner) -> Result<u32, Failure> {
        let id = self.next;
        self.routing
            .open(owner.domain, id)
            .ok_or(Failure::Refused)?;
        self.next += 1;
        self.sessions.insert(
            id,
            Session {
                owner,
                turns: Vec::new(),
            },
        );
        Ok(id)
    }

    fn append(&mut self, session: u32, tokens: &[u32]) -> Result<u64, Failure> {
        let s = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        let at_fork = self.at_fork(session, s);
        let s = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        s.say(tokens, at_fork)?;
        Ok(0)
    }

    fn generate(&mut self, session: u32, tokens: &[u32], params: Params) -> Result<Turn, Failure> {
        let s = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        let mut asked = s.clone();
        if !tokens.is_empty() {
            asked.say(tokens, self.at_fork(session, s))?;
        }
        self.complete(session, &asked, params).map(Turn::Call)
    }

    fn answered(
        &mut self,
        session: u32,
        tokens: &[u32],
        params: Params,
        answer: Answer,
        time_us: u64,
    ) -> Result<(Vec<u32>, u64), Failure> {
        let reply = answer.map_err(|e| match e {
            // Too slow a request, or too many: not this one's fault.
            http::Error::Status(408 | 429) => Failure::Unavailable,
            http::Error::Status(400..=499) => Failure::Refused,
            _ => Failure::Unavailable,
        })?;
        let text = reply["choices"][0]["message"]["content"]
            .as_str()
            .ok_or(Failure::Unavailable)?;
        // At most what was asked for, whatever the provider counts as a
        // token.
        let bytes: Vec<u8> = text.bytes().take(params.max as usize).collect();
        self.count(&reply);
        if !tokens.is_empty() {
            self.append(session, tokens)?;
        }
        let s = self.sessions.get_mut(&session).ok_or(Failure::NoSession)?;
        s.turns.push((Role::Assistant, bytes.clone()));
        Ok((bytes.into_iter().map(u32::from).collect(), time_us))
    }

    fn calls(&self, session: u32, request: &Request) -> bool {
        match request {
            Request::Generate { .. } => true,
            Request::Fork { .. } => (self.sessions.get(&session))
                .is_some_and(|s| s.ends_on_user() && !self.at_fork(session, s)),
            _ => false,
        }
    }

    /// Each is a thread of the host, and paid for.
    fn places(&self) -> usize {
        CALLS_MAX
    }

    fn close(&mut self, session: u32) -> Result<(), Failure> {
        let s = self.sessions.remove(&session).ok_or(Failure::NoSession)?;
        self.routing.close(s.owner.domain, session);
        Ok(())
    }

    fn fork(&mut self, session: u32) -> Result<(u32, u64, Option<Call>), Failure> {
        let s = self.sessions.get(&session).ok_or(Failure::NoSession)?;
        let (s, new) = (s.clone(), !self.at_fork(session, s));
        let id = self.next;
        self.routing
            .fork(s.owner.domain, session, id, s.len())
            .ok_or(Failure::Refused)?;
        self.next += 1;
        // Writes the shared prefix once, for every copy to read.
        let warm = Params {
            max: 1,
            temperature: 0,
            seed: 0,
        };
        let call = (new && s.ends_on_user()).then(|| self.complete(session, &s, warm));
        self.sessions.insert(id, s);
        Ok((id, 0, call.transpose()?))
    }

    fn warmed(&mut self, answer: Answer) -> u64 {
        answer.map_or(0, |reply| self.count(&reply))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{PEER, owner};
    use super::super::{Broker, Engine, Peer};
    use super::*;
    use rhizo_accel::frame::{Header, Reply, Request};
    use rhizo_accel::{Budget, Rights};
    use xtask::fake_api;

    /// Not a real key: the fake checks it, and nothing else ever sees it.
    const KEY: &str = "test-key-not-a-real-secret";
    const MODEL: &str = "fake-hosted-model";
    const LONG: &str = "A long shared prompt. ";

    fn gateway(
        lifetime: Lifetime,
    ) -> (
        Broker<Api>,
        std::sync::Arc<std::sync::Mutex<fake_api::State>>,
    ) {
        let (url, state) = fake_api::start("127.0.0.1", KEY, MODEL).unwrap();
        let api = Api::new(&url, MODEL, KEY.into(), [5; 32], lifetime).unwrap();
        (Broker::new(api), state)
    }

    fn at(domain: u32) -> Header {
        Header { id: 1, domain }
    }

    fn open(broker: &mut Broker<Api>, domain: u32) -> u32 {
        open_as(broker, PEER, domain)
    }

    fn open_as(broker: &mut Broker<Api>, peer: Peer, domain: u32) -> u32 {
        let model = broker.engines[0].model();
        let budget = Budget {
            mem: 0,
            kv_host: 0,
            time: 0,
            sessions: 1,
        };
        match broker.handle(
            peer,
            at(domain),
            Request::Open {
                model,
                rights: Rights::INFER,
                budget,
            },
        )[..]
        {
            [Reply::Opened { session }] => session,
            ref other => panic!("{other:?}"),
        }
    }

    fn say(broker: &mut Broker<Api>, domain: u32, session: u32, text: &str) -> Vec<Reply> {
        say_as(broker, PEER, domain, session, text)
    }

    fn say_as(
        broker: &mut Broker<Api>,
        peer: Peer,
        domain: u32,
        session: u32,
        text: &str,
    ) -> Vec<Reply> {
        let tokens = text.bytes().map(u32::from).collect();
        let params = rhizo_accel::frame::Params {
            max: 64,
            temperature: 0,
            seed: 1,
        };
        broker.handle(
            peer,
            at(domain),
            Request::Generate {
                session,
                tokens,
                params,
            },
        )
    }

    fn text(replies: &[Reply]) -> String {
        match replies {
            [
                Reply::Tokens {
                    tokens, done: true, ..
                },
                Reply::Charge { .. },
            ] => tokens
                .iter()
                .map(|&t| char::from(u8::try_from(t).unwrap()))
                .collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn api_gateway_chats_in_byte_tokens() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let s = open(&mut broker, 1);
        let first = text(&say(&mut broker, 1, s, "Hello"));
        assert!(first.starts_with("answer "), "{first}");
        let second = text(&say(&mut broker, 1, s, "And then?"));
        assert_ne!(first, second, "the second turn sees the first answer");
        assert_eq!(state.lock().unwrap().writes, 2);

        // Byte tokens only; a session must end on the user's turn to
        // generate.
        let wide = broker.handle(
            PEER,
            at(1),
            Request::Append {
                session: s,
                tokens: vec![256],
            },
        );
        assert_eq!(
            wide,
            vec![Reply::Failed {
                session: s,
                failure: Failure::Refused
            }]
        );
        let params = rhizo_accel::frame::Params {
            max: 4,
            temperature: 0,
            seed: 1,
        };
        assert_eq!(
            broker.handle(
                PEER,
                at(1),
                Request::Generate {
                    session: s,
                    tokens: Vec::new(),
                    params
                }
            ),
            vec![Reply::Failed {
                session: s,
                failure: Failure::Refused
            }]
        );
        // A hosted model's KV state stays with its provider: its session
        // resumes from its tokens alone (design D7).
        assert_eq!(
            broker.handle(PEER, at(1), Request::Export { session: s }),
            vec![Reply::Failed {
                session: s,
                failure: Failure::Refused
            }]
        );
        let t = open(&mut broker, 1);
        let short = Request::Generate {
            session: t,
            tokens: vec![b'x'.into()],
            params,
        };
        match &broker.handle(PEER, at(1), short)[..] {
            [Reply::Tokens { tokens, .. }, _] => assert_eq!(tokens.len(), 4, "at most max"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn api_gateway_keeps_the_key_on_the_host() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let s = open(&mut broker, 1);
        let replies = say(&mut broker, 1, s, "Hello");
        let mut bytes = Vec::new();
        for r in &replies {
            r.encode(at(1), &mut bytes);
        }
        assert!(!bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        assert!(!format!("{:?}", broker.engines[0]).contains(KEY));
        assert_eq!(state.lock().unwrap().auth, vec![format!("Bearer {KEY}")]);

        // A wrong key is refused by the provider, and reported as such.
        let (url, _) = fake_api::start("127.0.0.1", KEY, MODEL).unwrap();
        let wrong = Api::new(
            &url,
            MODEL,
            "another-test-key".into(),
            [5; 32],
            Lifetime::Short,
        );
        let mut broker = Broker::new(wrong.unwrap());
        let s = open(&mut broker, 1);
        let failed = say(&mut broker, 1, s, "Hello");
        assert_eq!(
            failed,
            vec![Reply::Failed {
                session: s,
                failure: Failure::Refused
            }]
        );
        assert!(key_from_env("RHIZO_TEST_KEY_THAT_IS_NEVER_SET").is_err());
    }

    #[test]
    fn api_gateway_reuses_the_provider_cache_within_its_lifetime() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let s = open(&mut broker, 1);
        say(&mut broker, 1, s, &LONG.repeat(20));
        let after_first = broker.engines[0].prefilled();
        say(&mut broker, 1, s, "next");
        let second = broker.engines[0].prefilled() - after_first;
        assert!(
            second < after_first,
            "{second} computed again of {after_first}"
        );
        let counts = |st: &fake_api::State| (st.writes, st.reads);
        assert_eq!(counts(&state.lock().unwrap()), (2, 1));

        // Past the short lifetime, the prefix is gone.
        state.lock().unwrap().now += 301;
        say(&mut broker, 1, s, "later");
        assert_eq!(state.lock().unwrap().reads, 1, "a miss");

        // The long lifetime outlives an hour's suspension.
        let (mut broker, state) = gateway(Lifetime::Long);
        let s = open(&mut broker, 1);
        say(&mut broker, 1, s, &LONG.repeat(20));
        state.lock().unwrap().now += 3600;
        say(&mut broker, 1, s, "next");
        assert_eq!(state.lock().unwrap().reads, 1, "a hit after an hour");
    }

    #[test]
    fn api_gateway_domains_never_share_a_cache_key() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let (a, b) = (open(&mut broker, 1), open(&mut broker, 2));
        let same = "The same prompt in both domains";
        let in_a = text(&say(&mut broker, 1, a, same));
        let in_b = text(&say(&mut broker, 2, b, same));
        assert_eq!(in_a, in_b, "the same answer");
        let st = state.lock().unwrap();
        assert_eq!(
            (st.writes, st.reads),
            (2, 0),
            "domain 2 did not read domain 1's cache"
        );
        let expected: std::collections::BTreeSet<String> = [
            broker.engines[0].cache_key(owner(1)),
            broker.engines[0].cache_key(owner(2)),
        ]
        .into();
        assert_eq!(st.keys, expected);
        drop(st);
        // Another broker's secret gives other keys.
        let other = Api::new(
            "http://127.0.0.1:1",
            MODEL,
            KEY.into(),
            [6; 32],
            Lifetime::Short,
        );
        assert_ne!(
            other.unwrap().cache_key(owner(1)),
            broker.engines[0].cache_key(owner(1))
        );

        // Spec `accelerators`, "The same prompt in two VMs": domain 1 of
        // another boot is another owner.
        let vm = Peer {
            connection: 2,
            boot: [2; 16],
        };
        let d = open_as(&mut broker, vm, 1);
        say_as(&mut broker, vm, 1, d, same);
        let st = state.lock().unwrap();
        assert_eq!((st.writes, st.reads, st.keys.len()), (3, 0, 3));
        drop(st);

        // Sessions of one domain share its cache.
        let c = open(&mut broker, 1);
        say(&mut broker, 1, c, same);
        assert_eq!(state.lock().unwrap().reads, 1);
    }

    /// Spec `accelerators`, "Ten forks on a hosted model": the shared
    /// prefix is written once, at the fork point, and each copy's turn
    /// reads it, under the domain's one key; a copy computes only its own
    /// turn.
    #[test]
    fn api_gateway_ten_forks_one_cache_write() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let s = open(&mut broker, 1);
        let long = LONG.repeat(40);
        let tokens = long.bytes().map(u32::from).collect();
        broker.handle(PEER, at(1), Request::Append { session: s, tokens });
        let copies: Vec<u32> = (0..10)
            .map(
                |_| match broker.handle(PEER, at(1), Request::Fork { session: s })[..] {
                    [Reply::Forked { session, .. }] => session,
                    ref other => panic!("{other:?}"),
                },
            )
            .collect();
        let warmed = broker.engines[0].prefilled();
        assert!(warmed >= long.len() as u64, "the prefix computed once");
        let answers: Vec<String> = copies
            .iter()
            .enumerate()
            .map(|(i, &c)| text(&say(&mut broker, 1, c, &format!("Copy {i}?"))))
            .collect();
        let st = state.lock().unwrap();
        assert_eq!((st.writes, st.reads), (1, 10));
        assert_eq!(st.keys, [broker.engines[0].cache_key(owner(1))].into());
        drop(st);
        let own = (broker.engines[0].prefilled() - warmed) / 10;
        assert!(own < 64, "{own} tokens computed per copy");
        assert!(answers.windows(2).all(|w| w[0] != w[1]), "their own turns");
    }

    /// Spec `accelerators`, "A provider's error" and "Sent again": a turn
    /// the provider fails fails alone, whatever its session held; sent
    /// again, the provider sees its text once (the answers name the whole
    /// prompt), and sessions of other domains never notice.
    #[test]
    fn api_gateway_an_error_fails_only_its_turn() {
        let (mut broker, state) = gateway(Lifetime::Short);
        let [s, sound, other] = [1, 1, 2].map(|d| open(&mut broker, d));
        for (statuses, failure) in [
            (vec![500], Failure::Unavailable),
            (vec![429], Failure::Unavailable),
            (vec![408, 503], Failure::Unavailable),
            (vec![400], Failure::Refused),
        ] {
            // The first round's turn opens the context; each later one
            // follows the tokens of a turn of `max` 0, which stay.
            for session in [s, sound] {
                let tokens = b"Listen. ".iter().map(|&b| b.into()).collect();
                broker.handle(PEER, at(1), Request::Append { session, tokens });
            }
            for status in statuses {
                state.lock().unwrap().failing.push(status);
                let failed = vec![Reply::Failed {
                    session: s,
                    failure,
                }];
                assert_eq!(say(&mut broker, 1, s, "Hello"), failed, "{status}");
            }
            let again = text(&say(&mut broker, 1, s, "Hello"));
            assert_eq!(again, text(&say(&mut broker, 1, sound, "Hello")));
            text(&say(&mut broker, 2, other, "Hello"));
        }
        // A provider that is not there.
        let api = Api::new(
            "http://127.0.0.1:1",
            MODEL,
            KEY.into(),
            [5; 32],
            Lifetime::Short,
        );
        let mut broker = Broker::new(api.unwrap());
        let s = open(&mut broker, 1);
        for _ in 0..2 {
            let failed = vec![Reply::Failed {
                session: s,
                failure: Failure::Unavailable,
            }];
            assert_eq!(say(&mut broker, 1, s, "Hello"), failed);
        }
    }

    /// One broker serves the fake model and a hosted one (design D8, task
    /// 3.2): each `Open` goes to the engine whose model it names, sessions
    /// get the broker's numbers, and a model no engine serves is refused.
    #[test]
    fn api_gateway_shares_a_broker_with_other_engines() {
        use super::super::Fake;
        let (url, state) = fake_api::start("127.0.0.1", KEY, MODEL).unwrap();
        let api = Api::new(&url, MODEL, KEY.into(), [5; 32], Lifetime::Short).unwrap();
        let fake: Box<dyn Engine> = Box::new(Fake::new(1 << 20));
        let mut broker = Broker::serving(vec![fake, Box::new(api)]);
        let budget = Budget {
            mem: 1 << 20,
            kv_host: 0,
            time: 0,
            sessions: 1,
        };
        let mut open = |model| {
            let rights = Rights::INFER;
            broker.handle(
                PEER,
                at(1),
                Request::Open {
                    model,
                    rights,
                    budget,
                },
            )
        };
        let [Reply::Opened { session: local }] = open(super::super::fake_model())[..] else {
            panic!("the fake model opens");
        };
        let [Reply::Opened { session: hosted }] = open(hosted_model(&url, MODEL))[..] else {
            panic!("the hosted model opens");
        };
        assert_eq!(
            open(hosted_model(&url, "another-model")),
            vec![Reply::Failed {
                session: 0,
                failure: Failure::NoModel
            }]
        );
        assert_ne!(local, hosted);
        let params = rhizo_accel::frame::Params {
            max: 4,
            temperature: 0,
            seed: 1,
        };
        let turn = |broker: &mut Broker<Box<dyn Engine>>, session| {
            let tokens = b"Hi".iter().map(|&b| u32::from(b)).collect();
            let turn = Request::Generate {
                session,
                tokens,
                params,
            };
            match &broker.handle(PEER, at(1), turn)[..] {
                [Reply::Tokens { tokens, .. }, Reply::Charge { .. }] => tokens.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(turn(&mut broker, local).len(), 4);
        let text: Vec<u8> = turn(&mut broker, hosted).iter().map(|&t| t as u8).collect();
        assert_eq!(&text, b"answ", "the hosted model answered");
        assert_eq!(
            state.lock().unwrap().writes,
            1,
            "the fake's turn never reached the API"
        );
        let [Reply::Forked { session: copy, .. }] =
            broker.handle(PEER, at(1), Request::Fork { session: hosted })[..]
        else {
            panic!("the hosted session forks on its engine");
        };
        assert!(![local, hosted].contains(&copy));
        assert_eq!(turn(&mut broker, copy).len(), 4);
    }

    #[test]
    fn api_gateway_names_models_by_endpoint_and_name() {
        let a = hosted_model("http://h:1", "m");
        assert_eq!(a, hosted_model("http://h:1", "m"));
        assert_ne!(a, hosted_model("http://h:1", "n"));
        assert_ne!(a, hosted_model("http://h:2", "m"));
    }
}
