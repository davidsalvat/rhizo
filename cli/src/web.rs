//! The HTTP server of `rhizo web` (design D3 and D4 of `add-web-chat`). It
//! holds the control socket, so whoever gets past it has every cell of the
//! VM: nothing is done for a request that did not prove its session, and
//! everything a stranger can make it hold is bounded.

mod door;
mod http;

use crate::floor::Floor;
use crate::proxy::Until;
use door::Door;
use http::{Head, Reply, body};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{Shutdown, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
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
    /// One of the page's commands.
    Do(Value),
}

struct Server<F> {
    /// The address served, as `Host` has it.
    host: String,
    /// The page's origin.
    origin: String,
    /// The cookie's name. Cookies do not look at the port, so it is in it.
    cookie: String,
    limit: Duration,
    door: Door,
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
    guest: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Place<'_> {
    /// Its request showed a session; whether there is a place inside.
    fn enter(&mut self) -> bool {
        let mut open = lock(self.open);
        if open.guests == MAX_GUESTS {
            return false;
        }
        open.strangers.retain(|(id, _)| *id != self.id);
        open.guests += 1;
        self.guest = true;
        true
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut open = lock(self.open);
        match self.guest {
            true => open.guests -= 1,
            false => open.strangers.retain(|(id, _)| *id != self.id),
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

impl<F: Fn(Asked) -> Reply + Send + Sync + 'static> Server<F> {
    /// The server of the page made of `files`, reached at `at`.
    fn new(at: SocketAddrV4, files: &'static [File], limit: Duration, inside: F) -> Self {
        Server {
            host: at.to_string(),
            origin: format!("http://{at}"),
            cookie: format!("rhizo-{}", at.port()),
            limit,
            door: Door::default(),
            files,
            inside,
            open: Mutex::default(),
        }
    }

    /// Serves who connects to `listener`, each in a thread.
    fn serve(self: &Arc<Self>, listener: &TcpListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // No descriptor left, most likely: some close within `limit`.
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let stream = Arc::new(stream);
            let id = self.admit(&stream);
            let server = Arc::clone(self);
            let thread = std::thread::Builder::new().spawn(move || {
                let mut place = Place {
                    open: &server.open,
                    id,
                    guest: false,
                };
                let by = Instant::now() + server.limit;
                let mut from = BufReader::new(Until(&stream, by));
                if let Some(reply) = server.answer(&mut from, &mut place) {
                    let _ = reply.send(&stream, server.limit);
                }
                // Its place is free before the client sees the end.
                drop(place);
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

    /// The reply to the request that comes `from` a connection, `None` if it
    /// did not come whole. What refuses it is looked at in this order, and
    /// nothing after it: `Host`, `Origin`, the session, the command.
    fn answer(&self, from: &mut impl BufRead, place: &mut Place) -> Option<Reply> {
        let head = match Head::read(from).ok()? {
            Some(head) => head,
            None => return Some(Reply::status(431)),
        };
        if head.header("host") != Some(&self.host) {
            return Some(Reply::status(403));
        }
        let Some((method, path, query)) = head.request() else {
            return Some(Reply::status(400));
        };
        if method == "GET" {
            if let Some(&(_, kind, bytes)) = self.files.iter().find(|(at, ..)| *at == path) {
                return Some(Reply::whole(200, kind, bytes));
            }
        } else if head.header("origin") != Some(&self.origin) {
            return Some(Reply::status(403));
        }
        if (method, path) == ("POST", "/enter") {
            return match body(&head, from).ok()? {
                Ok(asked) => Some(self.enter(asked["secret"].as_str().unwrap_or_default())),
                Err(status) => Some(Reply::status(status)),
            };
        }
        let cookies = head.header("cookie").unwrap_or_default();
        let token = head.header("x-rhizo-token").unwrap_or_default();
        if !self.door.knows(&self.cookie, cookies, token) {
            return Some(Reply::status(403));
        }
        if !place.enter() {
            return Some(Reply::status(503));
        }
        let asked = match (method, path) {
            ("GET", "/events") => Asked::Events,
            ("GET", "/task") => Asked::Task(query.into()),
            ("GET", "/files") => Asked::Files(query.into()),
            ("POST", "/do") => match body(&head, from).ok()? {
                Ok(command) => Asked::Do(command),
                Err(status) => return Some(Reply::status(status)),
            },
            (_, "/events" | "/task" | "/files" | "/do") => return Some(Reply::status(405)),
            _ => return Some(Reply::status(404)),
        };
        Some((self.inside)(asked))
    }

    /// Lets in who has the link's `secret`.
    fn enter(&self, secret: &str) -> Reply {
        match self.door.enter(secret) {
            Ok(Some(keys)) => {
                let token = json!({ "token": keys.token }).to_string();
                let cookie = format!(
                    "{}={}; Path=/; HttpOnly; SameSite=Strict",
                    self.cookie, keys.cookie
                );
                Reply::whole(200, "application/json", token.into_bytes()).with_cookie(cookie)
            }
            Ok(None) => Reply::status(403),
            Err(()) => Reply::status(503),
        }
    }
}

#[cfg(test)]
mod tests;
