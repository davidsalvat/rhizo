//! The HTTP server of `rhizo web` (design D3 and D4 of `add-web-chat`). It
//! holds the control socket, so whoever gets past it has every cell of the
//! VM: nothing is done for a request that did not prove its session, and
//! everything a stranger can make it hold is bounded.

mod commands;
mod confirm;
mod door;
mod files;
pub(crate) mod http;
mod kept;
mod lan;
mod maker;
mod models;
mod picture;
mod tasks;
mod wire;

use crate::chat::session::{Level, Role, Session, Unstarted};
use crate::chat::tools;
use crate::client::Client;
use crate::floor::Floor;
use crate::image::ask;
use crate::sheet::unused;
use crate::state::Dir;
use crate::{args, screen};
use commands::Who;
use door::{Door, Guest, Visit};
use http::{Head, Reply, body};
use models::Models;
use rhizo_control::{Body, CellInfo, Error, Message, Request, State};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tasks::{Give, Point, Tasks, Then, Tools, Words};
use wire::Wire;
use xtask::vmm::Vmm;

/// How long a request may take to come, and each part of its reply to go.
const LIMIT: Duration = Duration::from_secs(10);
/// Most connections that have not shown a session: one more closes the
/// oldest. Every request begins as one of them, so those that say nothing
/// must not keep the places.
const MAX_STRANGERS: usize = 32;
/// Most connections that have.
const MAX_GUESTS: usize = 64;

/// A file of the page: its path, its type and what it holds.
type File = (&'static str, &'static str, &'static [u8]);

/// A font of formulas.
macro_rules! font {
    ($name:literal) => {
        (
            concat!("/KaTeX_", $name, ".woff2"),
            "font/woff2",
            include_bytes!(concat!("../page/dist/KaTeX_", $name, ".woff2")),
        )
    };
}

/// What tells this page from that of another `rhizo`: one that is still open
/// in a browser goes on with its own code when a new server answers it, until
/// it is told of another here (`Store.take`).
fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let mut all = std::hash::DefaultHasher::new();
        PAGE.hash(&mut all);
        format!("{:016x}", all.finish())
    })
}

/// The page, as `cli/page/build.ts` built it.
const PAGE: &[File] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("../page/dist/index.html"),
    ),
    (
        "/page.js",
        "text/javascript",
        include_bytes!("../page/dist/page.js"),
    ),
    (
        "/page.css",
        "text/css",
        include_bytes!("../page/dist/page.css"),
    ),
    (
        "/licences.txt",
        "text/plain; charset=utf-8",
        include_bytes!("../page/dist/licences.txt"),
    ),
    font!("AMS-Regular"),
    font!("Caligraphic-Bold"),
    font!("Caligraphic-Regular"),
    font!("Fraktur-Bold"),
    font!("Fraktur-Regular"),
    font!("Main-Bold"),
    font!("Main-BoldItalic"),
    font!("Main-Italic"),
    font!("Main-Regular"),
    font!("Math-BoldItalic"),
    font!("Math-Italic"),
    font!("SansSerif-Bold"),
    font!("SansSerif-Italic"),
    font!("SansSerif-Regular"),
    font!("Script-Regular"),
    font!("Size1-Regular"),
    font!("Size2-Regular"),
    font!("Size3-Regular"),
    font!("Size4-Regular"),
    font!("Typewriter-Regular"),
];

/// What a request that proved its session asks. Only [`Asked::Do`] may
/// change anything, and only a `POST` is one.
#[derive(Debug, PartialEq)]
enum Asked {
    /// The whole state, then each change.
    Events,
    /// The conversation of the task the query names.
    Task(String),
    /// Files of the task the query names.
    Files(String),
    /// A picture among them, or among those of its tools.
    Picture(String),
    /// One of the page's commands, and who asks it, who may.
    Do(Value, By),
}

/// Whose session it is.
#[derive(Debug, Clone, PartialEq)]
struct By {
    session: door::Digest,
    here: bool,
    name: Option<String>,
}

/// What a server on a local network has besides (design D5).
struct Network {
    /// Whether an address is of it: others are closed unread.
    has: fn(Ipv4Addr) -> bool,
    tls: Arc<rustls::ServerConfig>,
    password: lan::Password,
    /// Writes down what strangers do, and who comes in.
    record: Box<Record>,
}
type Record = dyn Fn(&Value) -> Result<(), String> + Send + Sync;

/// How often connections from outside the network are written down.
const OUTSIDE: Duration = Duration::from_secs(60);

struct Server<F> {
    /// The address served, and on this computer the same by name, as `Host`
    /// has them. Nobody else can have that name: browsers ask no name server
    /// for it.
    hosts: Vec<String>,
    /// The cookie's name. Cookies do not look at the port, so it is in it.
    cookie: String,
    limit: Duration,
    /// Its own: what opens it opens no other server's.
    door: Arc<Door>,
    network: Option<Network>,
    files: &'static [File],
    /// Answers those inside.
    inside: F,
    open: Mutex<Open>,
}

/// The connections open.
#[derive(Default)]
struct Open {
    /// Those that have not shown a session, the oldest first.
    strangers: VecDeque<(u64, Arc<TcpStream>)>,
    guests: usize,
    next: u64,
}

/// The place a connection takes among those open.
struct Place<'a> {
    open: &'a Mutex<Open>,
    id: u64,
    /// The visit of a session it is, once inside.
    guest: Option<Visit<'a>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<'a> Place<'a> {
    /// Its request showed a session; whether there is a place inside.
    fn enter(&mut self, visit: Visit<'a>) -> bool {
        let mut open = lock(self.open);
        if open.guests == MAX_GUESTS {
            return false;
        }
        open.strangers.retain(|(id, _)| *id != self.id);
        open.guests += 1;
        self.guest = Some(visit);
        true
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut open = lock(self.open);
        match self.guest {
            Some(_) => open.guests -= 1,
            None => open.strangers.retain(|(id, _)| *id != self.id),
        }
    }
}

/// Refuses a port of this host that cells reach by an opening of `floor`:
/// they could try to get in.
fn unreached(floor: &Floor, vmm: Vmm, port: u16) -> Result<(), String> {
    let mut own = crate::floor::own_addresses()?;
    own.extend(xtask::hostnet::host_address(vmm).parse::<std::net::Ipv4Addr>());
    match floor.opens(&own, port) {
        true => Err(format!(
            "cells reach port {port} of this host (--model, --allow or --allow-host-port): \
             serve the page on another"
        )),
        false => Ok(()),
    }
}

/// `at` by name.
fn by_name(at: SocketAddrV4) -> String {
    format!("localhost:{}", at.port())
}

/// How the link has `at` on a kernel of this `release`: by name in WSL2, as
/// that is how Windows says a browser there reaches a server in it.
fn shown(at: SocketAddrV4, release: &str) -> String {
    if release.to_lowercase().contains("microsoft") {
        by_name(at)
    } else {
        at.to_string()
    }
}

impl<F: Fn(Asked) -> Reply + Send + Sync + 'static> Server<F> {
    /// The server of the page made of `files`, reached at `at`: on this
    /// computer, or on a `network`.
    fn new(
        at: SocketAddrV4,
        files: &'static [File],
        limit: Duration,
        network: Option<Network>,
        inside: F,
    ) -> Self {
        let cookie = format!("rhizo-{}", at.port());
        let (hosts, cookie) = match network {
            None => (vec![at.to_string(), by_name(at)], cookie),
            // A browser takes such a name from who has TLS only.
            Some(_) => (vec![at.to_string()], format!("__Host-{cookie}")),
        };
        Server {
            hosts,
            cookie,
            limit,
            door: Arc::default(),
            network,
            files,
            inside,
            open: Mutex::default(),
        }
    }

    /// Serves who connects to `listener`, each in a thread.
    fn serve(self: &Arc<Self>, listener: &TcpListener) {
        let mut outside = Outside::default();
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // No descriptor left, most likely: some close within `limit`.
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            // One that is gone already has none.
            let Ok(SocketAddr::V4(from)) = stream.peer_addr() else {
                continue;
            };
            let from = *from.ip();
            if let Some(network) = &self.network
                && !(network.has)(from)
            {
                drop(stream);
                outside.one_more(Instant::now(), &network.record);
                continue;
            }
            let stream = Arc::new(stream);
            let id = self.admit(&stream);
            let server = Arc::clone(self);
            let thread = std::thread::Builder::new().spawn(move || {
                let mut place = Place {
                    open: &server.open,
                    id,
                    guest: None,
                };
                let by = Instant::now() + server.limit;
                let tls = server.network.as_ref().map(|n| &n.tls);
                if let Ok(mut wire) = Wire::new(&stream, tls, by) {
                    let reply = server.answer(&mut BufReader::new(&mut wire), from, &mut place);
                    if let Some(reply) = reply {
                        // What a session has open ends with it.
                        let session = place.guest.as_ref().map(|visit| visit.cookie);
                        let goes_on = || session.is_none_or(|s| server.door.has(&s));
                        let _ = reply.send(&mut wire, server.limit, goes_on);
                    }
                    // Its place is free before the client sees the end.
                    drop(place);
                    let _ = wire.end();
                }
                let _ = stream.shutdown(Shutdown::Both);
            });
            if thread.is_err() {
                lock(&self.open).strangers.retain(|(of, _)| *of != id);
            }
        }
    }

    /// Takes a stranger in, closing the oldest if there is no place.
    fn admit(&self, stream: &Arc<TcpStream>) -> u64 {
        let mut open = lock(&self.open);
        if open.strangers.len() == MAX_STRANGERS
            && let Some((_, oldest)) = open.strangers.pop_front()
        {
            let _ = oldest.shutdown(Shutdown::Both);
        }
        let id = open.next;
        open.next += 1;
        open.strangers.push_back((id, Arc::clone(stream)));
        id
    }

    /// The reply to the request that comes by `from`, a connection of
    /// `address`, `None` if it did not come whole. What refuses it is looked
    /// at in this order, and nothing after it: `Host`, `Origin`, the session,
    /// the command.
    fn answer<'a>(
        &'a self,
        from: &mut impl BufRead,
        address: Ipv4Addr,
        place: &mut Place<'a>,
    ) -> Option<Reply> {
        let head = match Head::read(from).ok()? {
            Some(head) => head,
            None => return Some(Reply::status(431)),
        };
        let host = head.header("host").unwrap_or_default();
        if !self.hosts.iter().any(|h| h == host) {
            return Some(Reply::status(403));
        }
        let scheme = match self.network {
            None => "http://",
            Some(_) => "https://",
        };
        let Some((method, path, query)) = head.request() else {
            return Some(Reply::status(400));
        };
        if method == "GET" {
            if let Some(&(_, kind, bytes)) = self.files.iter().find(|(at, ..)| *at == path) {
                return Some(Reply::whole(200, kind, bytes));
            }
        } else if head.header("origin").and_then(|o| o.strip_prefix(scheme)) != Some(host) {
            return Some(Reply::status(403));
        }
        if (method, path) == ("POST", "/enter") {
            return match body(&head, from).ok()? {
                Ok(asked) => Some(self.enter(host, &asked, address)),
                Err(status) => Some(Reply::status(status)),
            };
        }
        let cookies = head.header("cookie").unwrap_or_default();
        let token = head.header("x-rhizo-token").unwrap_or_default();
        let now = Instant::now();
        let Some(visit) = self.door.visit(host, &self.cookie, cookies, token, now) else {
            return Some(Reply::status(403));
        };
        let by = By {
            session: visit.cookie,
            here: visit.here,
            name: visit.name.clone(),
        };
        if !place.enter(visit) {
            return Some(Reply::status(503));
        }
        let asked = match (method, path) {
            ("GET", "/events") => Asked::Events,
            ("GET", "/task") => Asked::Task(query.into()),
            ("GET", "/files") => Asked::Files(query.into()),
            ("GET", "/picture") => Asked::Picture(query.into()),
            // Refused before what it asks is read.
            ("POST", "/administer") if !by.here => return Some(Reply::status(403)),
            ("POST", "/do" | "/administer") => {
                let command = match body(&head, from).ok()? {
                    Ok(command) => command,
                    Err(status) => return Some(Reply::status(status)),
                };
                let who = command["do"].as_str().and_then(commands::who);
                match (who, path) {
                    (Some(Who::All), "/do") | (Some(Who::Here), "/administer") => {}
                    (Some(_), _) => return Some(Reply::status(403)),
                    (None, _) => return Some(Reply::status(400)),
                }
                Asked::Do(command, by)
            }
            (_, "/events" | "/task" | "/files" | "/picture" | "/do" | "/administer") => {
                return Some(Reply::status(405));
            }
            _ => return Some(Reply::status(404)),
        };
        Some((self.inside)(asked))
    }

    /// Lets in, by the name `host`, who has the link's secret, or on a
    /// network the password.
    fn enter(&self, host: &str, asked: &Value, address: Ipv4Addr) -> Reply {
        let secret = asked["secret"].as_str().unwrap_or_default();
        let now = Instant::now();
        let entered = match &self.network {
            None => self.door.enter(host, secret, now),
            Some(network) => {
                let name = asked["name"].as_str().and_then(name);
                match network.lets_in(secret, name, address, now) {
                    Ok(guest) => self.door.begin(host, Some(guest), now).map(Some),
                    Err(status) => return Reply::status(status),
                }
            }
        };
        match entered {
            Ok(Some(keys)) => {
                let token = json!({ "token": keys.token }).to_string();
                let cookie = format!(
                    "{}={}; Path=/; HttpOnly; SameSite=Strict{}",
                    self.cookie,
                    keys.cookie,
                    self.network.as_ref().map_or("", |_| "; Secure")
                );
                Reply::whole(200, "application/json", token.into_bytes()).with_cookie(cookie)
            }
            Ok(None) => Reply::status(403),
            Err(()) => Reply::status(503),
        }
    }
}

/// Longest name, in characters.
const MAX_NAME: usize = 32;

/// `typed` as a name, if it is one.
fn name(typed: &str) -> Option<String> {
    let name = crate::shown(typed.trim().as_bytes());
    (1..=MAX_NAME)
        .contains(&name.chars().count())
        .then_some(name)
}

impl Network {
    /// Who gives `secret` from `address`, by their `name`, or the status that
    /// keeps them out.
    fn lets_in(
        &self,
        secret: &str,
        name: Option<String>,
        address: Ipv4Addr,
        now: Instant,
    ) -> Result<Guest, u16> {
        let name = name.ok_or(400_u16)?;
        let record = |kind: &str| json!({ "kind": kind, "address": address.to_string() });
        let (status, record) = match self.password.tried(address, secret, now) {
            lan::Tried::Right => {
                let mut record = record("web-enter");
                record["name"] = name.as_str().into();
                (200, record)
            }
            lan::Tried::Wrong => (403, record("web-wrong-password")),
            lan::Tried::Refused { first: true } => (429, record("web-tries-refused")),
            lan::Tried::Refused { first: false } => return Err(429),
        };
        // Nobody comes in unless it is written down.
        (self.record)(&record).map_err(|_| 503_u16)?;
        match status {
            200 => Ok(Guest { name, address }),
            status => Err(status),
        }
    }
}

/// Connections from outside a network, which were closed.
#[derive(Default)]
struct Outside {
    /// How many since they were last written down, and when that was.
    many: u64,
    told: Option<Instant>,
}

impl Outside {
    /// Counts one, and has `record` write down how many there were if that
    /// was not done for a while.
    fn one_more(&mut self, now: Instant, record: &Record) {
        self.many += 1;
        if self.told.is_none_or(|at| now.duration_since(at) >= OUTSIDE) {
            let _ = record(&json!({ "kind": "web-outside", "connections": self.many }));
            (self.many, self.told) = (0, Some(now));
        }
    }
}

/// How often an open stream says something, if only an empty line: a browser
/// that went is noticed by writing to it, and its place is free then.
const PULSE: Duration = Duration::from_secs(1);
/// How often it is looked whether a task's cell was suspended elsewhere.
const SUSPENDED: Duration = Duration::from_secs(2);

/// The tasks, and who waits for them to change.
#[derive(Default)]
struct Board {
    tasks: Mutex<Tasks>,
    changed: Condvar,
}

impl Board {
    fn with<T>(&self, change: impl FnOnce(&mut Tasks) -> T) -> T {
        let result = change(&mut lock(&self.tasks));
        self.changed.notify_all();
        result
    }

    /// The whole state, then the changes as they come. A browser too far
    /// behind gets no more, and the whole state when it asks again. Nothing
    /// is held between two lines but how far it is.
    fn events(self: Arc<Self>) -> impl Iterator<Item = String> + Send {
        let mut seen = None;
        std::iter::from_fn(move || {
            let mut tasks = lock(&self.tasks);
            let Some(before) = seen else {
                let (whole, count) = tasks.whole(Instant::now());
                seen = Some(count);
                return Some(whole);
            };
            if tasks.count() == before {
                let waited = self.changed.wait_timeout(tasks, PULSE);
                tasks = waited.unwrap_or_else(|e| e.into_inner()).0;
            }
            seen = Some(tasks.count());
            tasks.changes(before)
        })
    }
}

/// The side of the page's server that speaks to the kernel.
struct Work {
    dir: Dir,
    board: Arc<Board>,
    /// The models and the agent of a new task, if the page can start one.
    agent: Option<(Models, args::Agent)>,
    /// The most model requests of its messages, if not the agent's own.
    steps: Option<u32>,
    /// Held while an agent starts: the first one loads module `python`.
    starting: Mutex<()>,
    /// Held while cells that are over end: who needs their room waits for it.
    sweeping: Mutex<()>,
    confirm: confirm::Confirm,
    /// Whether the VM has Python, once a designer was told.
    python: OnceLock<bool>,
    /// The doors of the servers, whose sessions it lists and ends.
    doors: Vec<Arc<Door>>,
}

impl Work {
    /// Does what a browser inside asks.
    fn answer(self: &Arc<Self>, asked: &Asked) -> Reply {
        let done = match asked {
            Asked::Events => return Reply::Lines(Box::new(Arc::clone(&self.board).events())),
            Asked::Task(query) => {
                let id = query.strip_prefix("id=").and_then(|id| id.parse().ok());
                let tasks = lock(&self.board.tasks);
                return match id.and_then(|id| tasks.conversation(id)) {
                    Some(said) => json_reply(200, said),
                    None => Reply::status(404),
                };
            }
            Asked::Files(query) => match self.files(query) {
                Some(files) => files,
                None => return Reply::status(404),
            },
            Asked::Picture(query) => match self.picture(query) {
                Some(Ok((kind, bytes))) => return Reply::whole(200, kind, bytes),
                Some(Err(why)) => Err(why),
                None => return Reply::status(404),
            },
            Asked::Do(command, by) => {
                let model = command["model"].as_str();
                let text = command["text"].as_str().unwrap_or_default();
                let task = command["task"].as_u64().and_then(|id| id.try_into().ok());
                let task = task.filter(|&id| lock(&self.board.tasks).has(id));
                let level = match &command["level"] {
                    Value::Null => Some(Level::default()),
                    level => level.as_str().and_then(Level::called),
                };
                let Some(level) = level else {
                    return Reply::status(400);
                };
                let words = |text| Words {
                    text,
                    by: by.name.as_deref(),
                    level,
                };
                let texts = command["texts"].as_array().into_iter().flatten();
                match (command["do"].as_str(), task) {
                    (Some("new"), _) => self.new_task(words(text)),
                    (Some("sessions"), _) => Ok(self.sessions(&by.session)),
                    (Some("end-session"), _) => {
                        self.end_session(command["id"].as_str().unwrap_or_default(), by)
                    }
                    (Some("design"), _) => self.design(command),
                    (Some("say"), Some(id)) => self.say(id, words(text)),
                    (Some("start"), Some(id)) => self.start_again(id),
                    (Some("delete"), Some(id)) => self.delete(id),
                    (Some("wake"), Some(id)) => self.wake(id),
                    (Some("stop"), Some(id)) => self.stop(id),
                    (Some("ideas"), Some(id)) => {
                        // One that is no text is empty, which is refused.
                        let texts = texts.map(|t| words(t.as_str().unwrap_or_default()));
                        self.ideas(id, &texts.collect::<Vec<_>>())
                    }
                    (Some("use"), Some(id)) => {
                        let done = self.board.with(|t| t.use_idea(id, Instant::now()));
                        self.sweep();
                        done.map(|()| json!({}))
                    }
                    (Some("explain"), Some(id)) => match command["n"].as_u64() {
                        Some(n) => {
                            let of = |what: &str| command[what].as_str().unwrap_or_default();
                            let point = command["words"].as_str().map(|words| Point {
                                words,
                                around: of("around"),
                                place: of("place"),
                                question: text,
                                level,
                            });
                            self.explain(id, n, point)
                        }
                        None => return Reply::status(400),
                    },
                    (Some("pin"), Some(id)) => match command["on"].as_bool() {
                        Some(on) => {
                            let done = self.board.with(|t| t.pin(id, on, Instant::now()));
                            done.map(|()| json!({}))
                        }
                        None => return Reply::status(400),
                    },
                    (Some("bring-back"), Some(id)) => {
                        let done = self.board.with(|t| t.bring_back(id, Instant::now()));
                        done.map(|()| json!({}))
                    }
                    (Some("answer"), Some(id)) => self.answer_card(id, command),
                    (
                        Some(
                            "say" | "start" | "delete" | "answer" | "wake" | "stop" | "ideas"
                            | "use" | "bring-back" | "model" | "explain" | "pin",
                        ),
                        None,
                    ) => return Reply::status(404),
                    (Some("new-with"), _) => match (command["text"].as_str(), model) {
                        (Some(text), Some(model)) => self.new_with(words(text), model),
                        _ => return Reply::status(400),
                    },
                    (Some("models"), _) => self.has_model().map(|(models, _)| models.list()),
                    (Some("model"), Some(id)) => match model {
                        Some(model) => self.change(id, model),
                        None => return Reply::status(400),
                    },
                    (Some("unload"), _) => match model {
                        Some(model) => self.unload(model, command["confirm"].as_str(), by.session),
                        None => return Reply::status(400),
                    },
                    (Some("choices"), _) => Ok(self.choices()),
                    (Some("sheet"), _) => maker::card(&self.dir, command),
                    (Some("make"), _) => self.make(command),
                    (Some("keep"), _) => kept::keep(&self.dir, command),
                    (Some("forget"), _) => kept::forget(&self.dir, command),
                    (Some("groups"), _) => maker::groups(&self.dir),
                    (Some("rules"), _) => maker::rules_card(&self.dir, command),
                    (Some("start-group"), _) => maker::start_group(&self.dir, command),
                    (Some("summary"), _) => maker::summary(&self.dir, command),
                    (Some("stop-group"), _) => maker::stop_group(&self.dir, command),
                    _ => return Reply::status(400),
                }
            }
        };
        match done {
            Ok(done) => json_reply(200, done.to_string()),
            Err(why) => json_reply(409, json!({ "why": why }).to_string()),
        }
    }

    /// The models and the agent of a new task.
    fn has_model(&self) -> Result<&(Models, args::Agent), String> {
        let none = "started with no model: `rhizo web --llm URL --model NAME`";
        self.agent.as_ref().ok_or(none.into())
    }

    /// Who is inside, and which of them is `own`.
    fn sessions(&self, own: &door::Digest) -> Value {
        let now = Instant::now();
        let rows = self.doors.iter().flat_map(|door| door.list(now));
        let rows = rows.map(|row| {
            let since = row.since.duration_since(SystemTime::UNIX_EPOCH);
            json!({
                "id": row.id,
                "you": row.id == door::id(own),
                "name": row.guest.as_ref().map(|g| &g.name),
                "address": row.guest.as_ref().map(|g| g.address.to_string()),
                "since_ms": since.map_or(0, |t| t.as_millis() as u64),
            })
        });
        json!({ "sessions": rows.collect::<Vec<_>>() })
    }

    /// Ends the session that the list has as `id`, as `by` asks.
    fn end_session(&self, id: &str, by: &By) -> Result<Value, String> {
        let ended = self.doors.iter().find_map(|door| door.end(id, by.here));
        let of = ended.ok_or("it ended already, or it is of the server's computer")?;
        self.record(&json!({
            "kind": "web-session-end",
            "name": of.as_ref().map(|g| &g.name),
            "address": of.as_ref().map(|g| g.address.to_string()),
            "by": by.name,
        }))?;
        let whose = of.map_or("on this computer".into(), |g| {
            format!("of {} ({})", g.name, g.address)
        });
        screen::say(&format!("a session {whose} was ended from the page"));
        Ok(json!({}))
    }

    fn new_task(self: &Arc<Self>, words: Words) -> Result<Value, String> {
        self.has_model()?;
        let id = self.board.with(|t| t.new_task(words, Instant::now()))?;
        self.start(id);
        Ok(json!({ "task": id }))
    }

    /// A new task with the model that the page has as `model`.
    fn new_with(self: &Arc<Self>, words: Words, model: &str) -> Result<Value, String> {
        let model = self.has_model()?.0.choose(model)?;
        let id = self.board.with(|t| t.new_task(words, Instant::now()))?;
        self.board.with(|t| t.model(id, &model, Instant::now()));
        let record = json!({ "kind": "task-model", "task": id, "model": model });
        if let Err(why) = self.record(&record) {
            self.board.with(|t| t.delete(id));
            return Err(why);
        }
        self.start(id);
        Ok(json!({ "task": id }))
    }

    /// Gives task `id` the model that the page has as `model`, from its next
    /// question on. Its cell and what was said stay.
    fn change(&self, id: u32, model: &str) -> Result<Value, String> {
        let models = &self.has_model()?.0;
        let model = models.choose(model)?;
        let (path, before) = self.board.with(|t| t.path(id))?;
        if model == before {
            return Ok(json!({}));
        }
        let record = json!({
            "kind": "task-model", "task": id, "model": model, "before": before,
        });
        self.record(&record)?;
        if let Err(why) = crate::gate::change(&self.dir, &path, &models.server, &model) {
            let not = json!({ "kind": "task-model-kept", "task": id, "model": before });
            return Err(self.record(&not).err().unwrap_or(why));
        }
        self.board.with(|t| t.changed(id, &model, Instant::now()));
        Ok(json!({}))
    }

    /// Has the model server unload the model that the page has as `model`. If
    /// tasks use it, only once `session` sent the `number` it got for that.
    fn unload(
        &self,
        model: &str,
        number: Option<&str>,
        session: door::Digest,
    ) -> Result<Value, String> {
        let models = &self.has_model()?.0;
        let model = models.loaded(model)?;
        let users = lock(&self.board.tasks).users(&model)?;
        if !users.is_empty() {
            let what = json!({ "unload": model, "tasks": users });
            let confirm = self.confirm.ask(session, number, what, Instant::now())?;
            if let Some(number) = confirm {
                return Ok(json!({ "confirm": number, "tasks": users }));
            }
        }
        let ids: Vec<_> = users.iter().map(|u| u["task"].clone()).collect();
        self.record(&json!({ "kind": "model-unload", "model": model, "tasks": ids }))?;
        models.unload(&model)?;
        Ok(json!({}))
    }

    /// Writes `what` in the host's audit log, before it is done.
    fn record(&self, what: &Value) -> Result<(), String> {
        crate::audit::append_host(&crate::audit::dir(&self.dir.0), what)
    }

    /// Starts an agent for task `id`, which waits for one.
    fn start(self: &Arc<Self>, id: u32) {
        self.listen(id, move |work, client| {
            let (models, agent) = work.has_model()?;
            let llm = &models.llm;
            let model = &(work.board).with(|t| t.model(id, &models.given, Instant::now()));
            let one = lock(&work.starting);
            let (designs, group) = work.board.with(|t| (t.designs(id), t.group(id)));
            let there = designs.then(|| {
                let python = *work.python.get_or_init(|| maker::has_python(client));
                maker::there(&work.dir, python, group.as_deref())
            });
            let mut session = Session::new(client);
            let needs = |why: &Unstarted, _: &dyn Fn(u32) -> u64| match why {
                Unstarted::Full { needs, .. } => Some(*needs),
                Unstarted::Other(_) => None,
            };
            let started = work.in_room(needs, || match &there {
                Some(there) => (session.giver((llm, model), Role::Design, there, screen::say))
                    .map(|(cell, way)| (cell, args::Agent::Bare, way)),
                None => session.start(llm, model, (*agent, work.steps, true), screen::say),
            });
            drop(one);
            let (cell, agent, way) = started.map_err(|e| e.words(tasks::DELETE))?;
            let tools = match agent {
                args::Agent::Bare => Tools::None,
                args::Agent::Apart { .. } => Tools::Copied,
                _ => Tools::Afresh,
            };
            let there =
                (work.board).with(|t| t.started(id, cell, &way.path, tools, Instant::now()));
            match there {
                true => Ok(()),
                // It was deleted meanwhile.
                false => session.end(cell).map(|_| ()),
            }
        });
    }

    fn start_again(self: &Arc<Self>, id: u32) -> Result<Value, String> {
        if self.board.with(|t| t.start(id, Instant::now())) {
            self.start(id);
        }
        Ok(json!({}))
    }

    /// Resumes the cell of task `id`.
    fn wake(&self, id: u32) -> Result<Value, String> {
        let cell = self.board.with(|t| t.cell(id));
        let cell = cell.ok_or("it has no cell")?;
        let mut client = Client::connect(&self.dir)?;
        // It kept its room.
        Session::new(&mut client).wake(cell)?;
        self.board
            .with(|t| t.suspended(cell, false, Instant::now()));
        Ok(json!({}))
    }

    /// Ends the agent of task `id`, and forgets it.
    fn delete(&self, id: u32) -> Result<Value, String> {
        let ended = self.board.with(|t| t.cell(id));
        ended.map_or(Ok(()), |cell| self.kill(cell))?;
        // One that started meanwhile has no task any more.
        let left = self.board.with(|t| t.delete(id));
        let left = left.filter(|_| ended.is_none());
        left.map_or(Ok(()), |cell| self.kill(cell))?;
        self.sweep();
        Ok(json!({}))
    }

    /// Ends the cell of task `id` in the middle of its turn. The task goes on
    /// in the copy from before it, which its thread hears once that ended.
    fn stop(&self, id: u32) -> Result<Value, String> {
        let text = self.board.with(|t| t.stop(id, Instant::now()))?;
        self.sweep();
        Ok(json!({ "text": text }))
    }

    /// Tries each of `texts` in a copy of task `id`.
    fn ideas(self: &Arc<Self>, id: u32, texts: &[Words]) -> Result<Value, String> {
        if self.board.with(|t| t.is_suspended(id)) {
            self.wake(id)?;
        }
        let cell = self
            .board
            .with(|t| t.try_ideas(id, texts, Instant::now()))?;
        let copies = self.beside(cell, texts.len() as u32);
        let ideas = self.board.with(|t| {
            let there = copies.clone().unwrap_or_default();
            t.tried(id, texts, there, Instant::now())
        });
        self.sweep();
        for &(idea, copy) in &ideas {
            self.hear_copy(idea, copy);
        }
        let work = Arc::clone(self);
        let made: Vec<u32> = ideas.iter().map(|&(idea, _)| idea).collect();
        // The copies answer meanwhile.
        std::thread::spawn(move || {
            if !made.is_empty() {
                let held = work.held(cell);
                work.board.with(|t| t.holds(&made, held));
            }
            if let Some(give) = work.board.with(|t| t.goes_on(id, Instant::now())) {
                work.give(give);
            }
        });
        copies.map_err(|why| match is_full(&why) {
            true => {
                "the VM has no memory for so many: try fewer, delete a task, or start a larger \
                     VM (`rhizo up --memory`)"
                    .into()
            }
            false => why,
        })?;
        let ideas: Vec<u32> = ideas.iter().map(|&(idea, _)| idea).collect();
        Ok(json!({ "tasks": ideas }))
    }

    /// Makes `n` copies of `cell` that show something beside its task.
    fn beside(&self, cell: u32, n: u32) -> Result<Vec<u32>, String> {
        let copies = self.in_room(
            |e: &String, limit| is_full(e).then(|| limit(cell).saturating_mul(n.into())),
            || self.copies(cell, n),
        )?;
        // Those of a cell from a sheet are suspended and ended as it is.
        let noted = (copies.iter()).try_for_each(|&copy| unused::goes_on(&self.dir, cell, copy));
        match noted {
            Ok(()) => Ok(copies),
            Err(why) => {
                self.board.with(|t| t.over.extend(copies));
                Err(why)
            }
        }
    }

    /// Hears `copy`, whose task `id` has a message for it.
    fn hear_copy(self: &Arc<Self>, id: u32, copy: u32) {
        self.listen(id, move |work, client| {
            Session::new(client).join(copy)?;
            if let Some(give) = work.board.with(|t| t.heard(id, Instant::now())) {
                work.give(give);
            }
            Ok(())
        });
    }

    /// Explains what line `n` of task `id` offers, or `point` of the answer
    /// that ends there, in a copy of it, which goes on by itself (design D8 and
    /// D10 of `fit-answers-to-the-reader`).
    fn explain(self: &Arc<Self>, id: u32, n: u64, point: Option<Point>) -> Result<Value, String> {
        if self.board.with(|t| t.is_suspended(id)) {
            self.wake(id)?;
        }
        let cell = (self.board).with(|t| t.try_explain(id, n, point, Instant::now()))?;
        let copy = self.beside(cell, 1).map(|copies| copies[0]);
        let made = copy.map(|copy| {
            let task = (self.board).with(|t| t.explained(id, n, point, copy, Instant::now()));
            task.map(|task| (task, copy))
        });
        self.sweep();
        if let Ok(Some((task, copy))) = made {
            self.hear_copy(task, copy);
        }
        if let Some(give) = self.board.with(|t| t.goes_on(id, Instant::now())) {
            self.give(give);
        }
        match made {
            Ok(Some((task, _))) => Ok(json!({ "task": task })),
            Ok(None) => Err("it was deleted".into()),
            Err(why) if is_full(&why) => {
                Err("the VM has no memory for a copy that explains".into())
            }
            Err(why) => Err(why),
        }
    }

    /// The files of `cell` now.
    fn held(&self, cell: u32) -> Result<files::Held, String> {
        let mut client = Client::connect(&self.dir)?;
        let end = Instant::now() + files::MAX_TIME;
        files::held(&mut |r| Ok(client.call(r)?.body), cell, end)
    }

    /// The files of the task that `query` names, or the one there that it
    /// names too; nothing if it is no such query or task.
    fn files(&self, query: &str) -> Option<Result<Value, String>> {
        let query = query.strip_prefix("id=")?;
        let (id, path) = match query.split_once("&at=") {
            Some((id, at)) => (id, Some(files::path(at)?)),
            None => (query, None),
        };
        let id = id.parse().ok()?;
        let mut tasks = lock(&self.board.tasks);
        if !tasks.has(id) {
            return None;
        }
        let found = tasks.files(id);
        drop(tasks);
        Some(found.and_then(|(cell, was)| {
            let mut client = Client::connect(&self.dir)?;
            let ask = &mut |r: &Request| Ok(client.call(r)?.body);
            match path {
                Some(path) => Ok(files::both(ask, cell, &path, was.as_deref().ok())),
                None => files::list(ask, cell, was.as_deref().map_err(|why| &why[..])),
            }
        }))
    }

    /// The picture that `query` names, of its task's tools or its agent;
    /// nothing if it is no such query or task.
    fn picture(&self, query: &str) -> Option<Result<(&'static str, Vec<u8>), String>> {
        let (id, at) = query.strip_prefix("id=")?.split_once("&at=")?;
        let (id, path) = (id.parse().ok()?, files::path(at)?);
        let mut tasks = lock(&self.board.tasks);
        if !tasks.has(id) {
            return None;
        }
        let found = tasks.files(id);
        drop(tasks);
        Some(found.and_then(|(cell, _)| {
            let mut client = Client::connect(&self.dir)?;
            let tools = tools::own(&mut client, cell)?;
            let cells: Vec<u32> = tools.into_iter().chain([cell]).collect();
            picture::read(&mut |r| Ok(client.call(r)?.body), &cells, &path)
        }))
    }

    /// Does `go`. If the VM has no room for what it `needs`, which is given
    /// what each cell has set aside, it is done again without as many of the
    /// copies kept for Stop and the ideas set aside as that takes: a task that
    /// starts needs the memory more. If all are not enough they stay.
    fn in_room<T, E>(
        &self,
        needs: impl Fn(&E, &dyn Fn(u32) -> u64) -> Option<u64>,
        mut go: impl FnMut() -> Result<T, E>,
    ) -> Result<T, E> {
        let done = go();
        let Err(why) = &done else { return done };
        let made = || -> Option<bool> {
            // The copy of an answer that just ended may still have its room.
            self.sweep();
            let mut client = Client::connect(&self.dir).ok()?;
            let Body::List(cells) = client.list(&Request::List).ok()?.body else {
                return None;
            };
            let Body::Stats(stats) = client.call(&Request::Stats).ok()?.body else {
                return None;
            };
            let limit = |cell| {
                let cell = cells.iter().find(|c| c.id == cell);
                let tree = cell.and_then(|c| c.tree.as_ref());
                tree.map_or(0, |t| t.limits.memory)
            };
            let short = needs(why, &limit)?.saturating_sub(stats.memory_free);
            Some(
                self.board
                    .with(|t| t.make_room(short, limit, Instant::now())),
            )
        };
        if made() != Some(true) {
            return done;
        }
        self.sweep();
        go()
    }

    /// Ends the cells that are of no task any more.
    fn sweep(&self) {
        let _held = lock(&self.sweeping);
        let over = std::mem::take(&mut lock(&self.board.tasks).over);
        if over.is_empty() {
            return;
        }
        // The cells under them, which end with them. One that ended has no
        // parent any more.
        let there = Client::connect(&self.dir).and_then(|mut c| tools::cells(&mut c));
        let there = there.unwrap_or_default();
        for cell in over {
            let under = |c: &&CellInfo| c.tree.as_ref().is_some_and(|t| t.parent == cell);
            match self.kill(cell) {
                // Again, so that `rhizo ps` does not list one for each
                // message. Without that it is only listed.
                Ok(()) => {
                    let under = there.iter().filter(under).map(|c| c.id);
                    let _ = under.chain([cell]).try_for_each(|cell| self.kill(cell));
                }
                Err(_) => lock(&self.board.tasks).over.push(cell),
            }
        }
    }

    /// Copies `cell`, for Stop.
    fn copy(&self, cell: u32) -> Result<u32, String> {
        match self.copies(cell, 1) {
            Ok(copies) => Ok(copies[0]),
            Err(why) if is_full(&why) => Err("the VM has no memory for the copy that takes".into()),
            Err(why) => Err(why),
        }
    }

    /// Makes `n` copies of `cell`.
    fn copies(&self, cell: u32, n: u32) -> Result<Vec<u32>, String> {
        let mut client = Client::connect(&self.dir)?;
        match Session::new(&mut client).fork(cell, n)?.0 {
            copies if copies.len() == n as usize => Ok(copies),
            other => Err(format!("unexpected copies {other:?}")),
        }
    }

    /// Tells of the tasks whose cells somebody suspends or resumes from
    /// elsewhere, for as long as the page is served.
    fn watch(&self) {
        loop {
            std::thread::sleep(SUSPENDED);
            let cells = lock(&self.board.tasks).cells();
            if cells.is_empty() {
                continue;
            }
            let asked = Instant::now();
            // Without a VM there is nothing to look at.
            let reply = Client::connect(&self.dir).and_then(|mut c| c.list(&Request::List));
            let Ok(Body::List(there)) = reply.map(|r| r.body) else {
                continue;
            };
            for cell in there.iter().filter(|c| cells.contains(&c.id)) {
                let is = matches!(cell.state, State::Suspended { .. });
                self.board.with(|t| t.suspended(cell.id, is, asked));
            }
        }
    }

    fn kill(&self, cell: u32) -> Result<(), String> {
        match Client::connect(&self.dir)?.call(&Request::Kill(cell)) {
            // Somebody may have ended it from a terminal.
            Err(why) if !why.starts_with(Error::NoCell.as_str()) => Err(why),
            _ => Ok(()),
        }
    }

    fn say(self: &Arc<Self>, id: u32, words: Words) -> Result<Value, String> {
        if self.board.with(|t| t.is_suspended(id)) {
            self.wake(id)?;
        }
        let (n, then) = self.board.with(|t| t.say(id, words, Instant::now()))?;
        match then {
            Then::Wait => {}
            Then::Give(give) => self.give(give),
            Then::Start => self.start(id),
        }
        Ok(json!({ "n": n }))
    }

    /// Gives `give` to its cell, which is copied first, or while it is refused
    /// the next that waits.
    /// On a connection of its own: no cell's output comes there, which could
    /// be too much to wait for the reply.
    fn give(&self, give: Give) {
        let mut next = Some(give);
        while let Some(give) = next {
            // The room of the last copy may be that of this one.
            self.sweep();
            // What explains is a copy itself: who does not want it deletes it.
            let copy = match self.board.with(|t| t.explains(give.task)) {
                true => Err("it is a copy already".into()),
                false => self.copy(give.cell),
            };
            (self.board).with(|t| t.copied(&give, copy, Instant::now()));
            let input = Request::Input {
                cell: give.cell,
                data: give.line().into_bytes(),
            };
            let asked = Client::connect(&self.dir).and_then(|mut c| c.call(&input));
            next = match asked {
                Ok(_) => None,
                Err(why) => (self.board).with(|t| t.refused(&give, &why, Instant::now())),
            };
        }
        self.sweep();
    }

    /// Hears the cell of task `id` until it ends, on a connection and a
    /// thread of its own, once `begin` has made it speak there.
    fn listen(
        self: &Arc<Self>,
        id: u32,
        begin: impl FnOnce(&Self, &mut Client) -> Result<(), String> + Send + 'static,
    ) {
        let work = Arc::clone(self);
        let cpus = match &work.agent {
            Some((_, args::Agent::Apart { size, .. })) => size.cpus,
            _ => tools::SIZE.cpus,
        };
        let hear = move || {
            let mut client = Client::connect(&work.dir)?;
            begin(&work, &mut client)?;
            loop {
                let (_, message) = client.next()?;
                let ended = match message {
                    Message::Ended { cell, .. } => Some(cell),
                    _ => None,
                };
                let mut give = (work.board).with(|t| t.hear(id, message, Instant::now()));
                work.look(id);
                if let Some(cell) = work.board.with(|t| t.begun(id)) {
                    let held = work.held(cell);
                    work.board.with(|t| t.holds(&[id], held));
                }
                if let Some((cell, channel)) = work.board.with(|t| t.take_lost(id))
                    && let Err(why) = tools::replace(&mut client, cell, cpus, channel)
                {
                    work.board.with(|t| t.note(id, &why, Instant::now()));
                }
                work.sweep();
                if let Some(ended) = ended {
                    let now = work.board.with(|t| t.cell(id));
                    let Some(copy) = now.filter(|&cell| cell != ended) else {
                        return Ok(());
                    };
                    unused::goes_on(&work.dir, ended, copy)?;
                    Session::new(&mut client).join(copy)?;
                    give = (work.board).with(|t| t.heard(id, Instant::now()));
                }
                if let Some(give) = give {
                    work.give(give);
                }
            }
        };
        let work = Arc::clone(self);
        std::thread::spawn(move || {
            let ended: Result<(), String> = hear();
            if let Err(why) = ended {
                work.board.with(|t| t.ended(id, &why, Instant::now()));
                work.sweep();
            }
        });
    }
}

/// Whether the kernel had no memory for what it was asked.
fn is_full(why: &str) -> bool {
    why.starts_with(Error::NoMemory.as_str())
}

fn json_reply(status: u16, body: String) -> Reply {
    Reply::whole(status, "application/json", body.into_bytes())
}

/// What serves the page on a local network at `at`, and what its users are to
/// be told.
fn network(dir: &Dir, at: SocketAddrV4) -> Result<(SocketAddrV4, Network, String), String> {
    lan::may_serve(*at.ip(), &crate::floor::own_addresses()?)?;
    let kept = dir.0.join("web.certificate");
    let certificate = lan::certificate(&kept, *at.ip(), SystemTime::now())?;
    let (password, shown) = lan::Password::new()?;
    let words = format!(
        "on the local network: https://{at}/ with the password {shown}\n\
         The browser warns of the certificate. Go on only if it shows this SHA-256 for it:\n{}",
        certificate.fingerprint
    );
    let log = crate::audit::dir(&dir.0);
    let network = Network {
        has: lan::local,
        tls: certificate.config,
        password,
        record: Box::new(move |of| {
            let (address, name) = (of["address"].as_str(), of["name"].as_str());
            let address = address.unwrap_or_default();
            screen::say(&match of["kind"].as_str() {
                Some("web-enter") => format!("{} came in from {address}", name.unwrap_or_default()),
                Some("web-wrong-password") => format!("a wrong password from {address}"),
                Some("web-tries-refused") => {
                    format!("too many wrong passwords: tries are refused, {address}'s first")
                }
                _ => format!("closed connections from outside: {}", of["connections"]),
            });
            crate::audit::append_host(&log, of)
        }),
    };
    Ok((at, network, words))
}

/// `rhizo web`: serves the page until it is ended.
pub fn run(dir: &Dir, web: args::Web) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    let floor = client.info.floor.as_ref();
    let floor = floor.ok_or("the VM's server does not say which of its ports cells reach")?;
    unreached(floor, Vmm::parse(&client.info.vmm)?, web.port)?;
    let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, web.port);
    let network = web
        .lan
        .map(|ip| network(dir, SocketAddrV4::new(ip, web.port)));
    let network = network.transpose()?;
    let board = Arc::new(Board::default());
    let mut work = Work {
        dir: dir.clone(),
        board: Arc::clone(&board),
        agent: None,
        steps: None,
        starting: Mutex::default(),
        sweeping: Mutex::default(),
        confirm: confirm::Confirm::default(),
        python: OnceLock::new(),
        doors: Vec::new(),
    };
    let mut joined = None;
    match web.chat {
        args::Chat::New {
            llm,
            model,
            agent,
            steps,
        } => {
            let server = crate::gate::server(&client, &llm)?;
            if let args::Agent::Apart {
                language,
                size,
                yes,
            } = agent
            {
                // Asked before anything is served.
                let asked = |question: &str| match yes {
                    true => Ok(Some(true)),
                    false => ask::at_terminal(question),
                };
                tools::template(&mut client, language, size.memory, asked, screen::say)?;
            }
            work.steps = steps;
            work.agent = Some((Models::new(server, llm, model), agent));
            board.with(|t| t.fresh = true);
        }
        args::Chat::Cell(cell) => {
            // Refused here if there is nothing to talk to.
            Session::new(&mut client).wake(cell)?;
            joined = Some((board.with(|t| t.join(cell, Instant::now()))?, cell));
        }
    }
    drop(client);
    let serve_on = |at| TcpListener::bind(at).map_err(|e| format!("cannot serve on {at}: {e}"));
    let listener = serve_on(at)?;

    // What is done inside is known once the doors are.
    let does = Arc::new(OnceLock::<Arc<Work>>::new());
    let inside = {
        let does = Arc::clone(&does);
        move |asked: Asked| does.get().expect("set before it is served").answer(&asked)
    };
    let server = Arc::new(Server::new(at, PAGE, LIMIT, None, inside.clone()));
    work.doors.push(Arc::clone(&server.door));
    let mut guests = None;
    if let Some((at, network, words)) = network {
        let server = Arc::new(Server::new(at, PAGE, LIMIT, Some(network), inside));
        work.doors.push(Arc::clone(&server.door));
        board.with(|t| t.shared = true);
        guests = Some((server, serve_on(at)?, words));
    }
    let work = Arc::new(work);
    let _ = does.set(Arc::clone(&work));
    if let Some((id, cell)) = joined {
        work.listen(id, move |_, client| {
            Session::new(client).join(cell).map(|_| ())
        });
    }
    {
        let work = Arc::clone(&work);
        std::thread::spawn(move || work.watch());
    }
    {
        let work = Arc::clone(&work);
        std::thread::spawn(move || {
            unused::keep(&work.dir, |cell, is| {
                work.board.with(|t| t.suspended(cell, is, Instant::now()));
            });
        });
    }
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let host = shown(at, &release);
    let link = {
        let server = Arc::clone(&server);
        move || match server.door.link() {
            Ok(secret) => screen::say(&format!(
                "open http://{host}/#{secret} (it works once; Enter for another, Ctrl-C to end)"
            )),
            Err(e) => screen::fail(&e),
        }
    };
    link();
    if let Some((server, listener, words)) = guests {
        screen::say(&words);
        std::thread::spawn(move || server.serve(&listener));
    }
    std::thread::spawn(move || {
        for _ in std::io::stdin().lines().map_while(Result::ok) {
            link();
        }
    });
    server.serve(&listener);
    Ok(())
}

#[cfg(test)]
mod tests;
