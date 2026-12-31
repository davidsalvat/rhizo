//! The process itself: this program again, started by [`super::Gate`]. It
//! holds the socket agents connect to and the one commands do, and nothing
//! else of the VM.

use super::book::{Book, Model};
use super::lock;
use super::model::{self, Answer, Failure};
use super::pieces::{self, Thinking};
use crate::accel::http::Timed;
use crate::web::http::{Head, words};
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most bytes of a request: the agents write 4 MiB.
pub const MAX_BODY: usize = 5 << 20;
/// How long a request may take to come, and its reply to go.
const LIMIT: Duration = Duration::from_secs(10);
/// How long a connection waits for its next request, if its place is not
/// needed.
const IDLE: Duration = Duration::from_secs(24 * 60 * 60);
/// Most connections with no request of a known path: one more closes the
/// oldest. An agent whose connection is closed between two requests makes
/// another.
pub const MAX_WAITING: usize = 256;
/// Most requests at once.
pub const MAX_ASKING: usize = 64;
/// The stack of a connection's thread: all of them count in the memory the
/// process may have.
const STACK: usize = 256 << 10;

/// What follows a path, the only thing there is at each.
const CONVERSATION: &str = "/v1/chat/completions";

/// What a command asks, a line of JSON.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Command {
    /// A path to a model.
    Open(Model),
    /// Another model for a path.
    Model {
        path: String,
        #[serde(flatten)]
        model: Model,
    },
}

struct Server {
    book: Mutex<Book>,
    places: Mutex<Places>,
    /// Held while a request is read into parts, which takes more than its
    /// bytes: one at a time.
    reading: Mutex<()>,
}

#[derive(Default)]
struct Places {
    /// Connections with no request of a known path, the oldest first.
    waiting: VecDeque<(u64, Arc<TcpStream>)>,
    asking: usize,
    next: u64,
}

/// The place of a connection.
struct Place<'a> {
    server: &'a Server,
    stream: &'a Arc<TcpStream>,
    id: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Place<'_> {
    /// Is among those that wait, closing the oldest if there is no place.
    fn wait(&self) {
        let mut places = lock(&self.server.places);
        if places.waiting.iter().any(|(id, _)| *id == self.id) {
            return;
        }
        places.waiting.push_back((self.id, Arc::clone(self.stream)));
        if places.waiting.len() > MAX_WAITING
            && let Some((_, oldest)) = places.waiting.pop_front()
        {
            let _ = oldest.shutdown(Shutdown::Both);
        }
    }

    fn leave(&self) {
        let mut places = lock(&self.server.places);
        places.waiting.retain(|(id, _)| *id != self.id);
    }
}

/// A request that goes on, of the path `found`.
struct Visit<'a> {
    server: &'a Server,
    found: String,
}

impl Drop for Visit<'_> {
    fn drop(&mut self) {
        lock(&self.server.book).end(&self.found);
        lock(&self.server.places).asking -= 1;
    }
}

/// A reply: its status and what follows, JSON if it is whole.
struct Reply<'a> {
    status: u16,
    body: Answer<'a>,
    /// The connection ends with it.
    last: bool,
    /// The request goes on until its reply is sent.
    visit: Option<Visit<'a>>,
}

impl Reply<'_> {
    /// Refuses a request that is not read to its end.
    fn refuse(status: u16, why: &str) -> Self {
        Reply {
            status,
            body: Answer::Whole(error(why)),
            last: true,
            visit: None,
        }
    }
}

fn error(why: &str) -> Vec<u8> {
    let body = json!({ "error": { "message": why } });
    body.to_string().into_bytes()
}

/// Takes what `args` give: the gate's directory, the socket of the agents and
/// that of the commands.
fn take(args: &[String]) -> Option<(&Path, TcpListener, UnixListener)> {
    let [dir, agents, commands] = args else {
        return None;
    };
    let given: [RawFd; 2] = [agents.parse().ok()?, commands.parse().ok()?];
    crate::confine::keep_only(&given).ok()?;
    // SAFETY: the parent gave these two to this process, which closes them
    // nowhere else.
    let [agents, commands] = given.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    Some((Path::new(dir), agents.into(), commands.into()))
}

/// Serves until the server that started it ends it.
pub fn main(args: &[String]) -> ! {
    let Some((dir, agents, commands)) = take(args) else {
        std::process::exit(2);
    };
    // Before the first thread, and before it reads a stranger's byte.
    let files = crate::confine::keeps_files();
    if let Err(why) = crate::confine::connecting(files.then_some(dir)) {
        eprintln!("rhizo: the model gate cannot confine itself: {why}");
        std::process::exit(1);
    }
    if !files {
        eprintln!(
            "rhizo: this kernel cannot keep the model gate from your files: Landlock (Linux \
             5.13) is missing or off"
        );
    }
    let (book, why) = Book::read(dir);
    if let Some(why) = why {
        eprintln!("rhizo: the model gate: {why}");
    }
    let server = Arc::new(Server {
        book: Mutex::new(book),
        places: Mutex::default(),
        reading: Mutex::default(),
    });
    let port = agents.local_addr().map_or(0, |a| a.port());
    let of = Arc::clone(&server);
    each(
        std::iter::from_fn(move || Some(commands.accept().map(|(s, _)| s))),
        move |stream| of.command(&stream, port),
    );
    let accept = std::iter::from_fn(move || Some(agents.accept().map(|(s, _)| s)));
    each(accept, move |stream| server.connection(&Arc::new(stream)));
    loop {
        std::thread::park();
    }
}

/// Does `f` with each of the connections `from`, in a thread.
fn each<S: Send + 'static>(
    from: impl Iterator<Item = io::Result<S>> + Send + 'static,
    f: impl Fn(S) + Send + Sync + 'static,
) {
    let f = Arc::new(f);
    let thread = || std::thread::Builder::new().stack_size(STACK);
    let accept = move || {
        for stream in from {
            let Ok(stream) = stream else {
                // No descriptor left, most likely.
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let f = Arc::clone(&f);
            // Without a thread to give it, the connection closes.
            let _ = thread().spawn(move || f(stream));
        }
    };
    if thread().spawn(accept).is_err() {
        std::process::exit(1);
    }
}

impl Server {
    /// Answers the commands of a connection.
    fn command(&self, stream: &UnixStream, port: u16) {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let done = match serde_json::from_str(&line) {
                Ok(Command::Open(model)) => lock(&self.book).open(model),
                Ok(Command::Model { path, model }) => lock(&self.book).change(path, model),
                Err(why) => Err(why.to_string()),
            };
            let reply = match done {
                Ok(path) => json!({ "port": port, "path": path }),
                Err(why) => json!({ "why": why }),
            };
            if writeln!(&*stream, "{reply}").is_err() {
                return;
            }
        }
    }

    /// Answers the requests of an agent's connection, one after another.
    fn connection(&self, stream: &Arc<TcpStream>) {
        let _ = stream.set_nodelay(true);
        let id = {
            let mut places = lock(&self.places);
            places.next += 1;
            places.next
        };
        let place = Place {
            server: self,
            stream,
            id,
        };
        place.wait();
        let until = Instant::now() + IDLE;
        let mut from = BufReader::new(Timed { stream, until });
        // The time of a request begins with its first byte.
        while matches!(from.fill_buf(), Ok(more) if !more.is_empty()) {
            from.get_mut().until = Instant::now() + LIMIT;
            let Some(mut reply) = self.request(&mut from, &place) else {
                return;
            };
            if self.send(stream, &mut reply).is_err() {
                return;
            }
            place.wait();
            drop(reply.visit);
            if reply.last {
                // What it still sends is read for a moment: closing on it
                // could take the reply from the agent.
                let _ = stream.shutdown(Shutdown::Write);
                from.get_mut().until = Instant::now() + Duration::from_secs(1);
                let _ = io::copy(&mut from.take(MAX_BODY as u64), &mut io::sink());
                return;
            }
            from.get_mut().until = Instant::now() + IDLE;
        }
    }

    /// The reply to the next request, `None` if there is nobody to give one
    /// to.
    fn request<'a>(
        &'a self,
        from: &mut BufReader<Timed<'_>>,
        place: &Place<'a>,
    ) -> Option<Reply<'a>> {
        let last = |status, why| Some(Reply::refuse(status, why));
        let Some(head) = Head::read(from).ok()? else {
            return last(431, "the request has too long a head");
        };
        let Some((method, path, query)) = head.request() else {
            return last(400, "that is no request");
        };
        // A page of a browser on this computer could spend what is not its.
        let kind = head.header("content-type").unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        if head.has("origin") || !kind.eq_ignore_ascii_case("application/json") {
            return last(403, "agents only");
        }
        let found = match (method, query, path.strip_suffix(CONVERSATION)) {
            ("POST", "", Some(path)) => path
                .strip_prefix('/')
                .and_then(|path| lock(&self.book).find(path)),
            _ => None,
        };
        let Some(found) = found else {
            return last(404, "there is nothing here");
        };
        let Some((visit, model, thinking)) = self.visit(found) else {
            return last(503, "too many requests at once");
        };
        place.leave();
        // Digits that are no number are too many.
        let len = head.header("content-length");
        let len = len.filter(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()));
        let len = match len.map(|l| l.parse().unwrap_or(usize::MAX)) {
            _ if head.has("transfer-encoding") => return last(400, "no length"),
            None => return last(400, "no length"),
            Some(len) if len > MAX_BODY => return last(413, "the conversation is too long"),
            Some(len) => len,
        };
        let mut body = vec![0; len];
        from.read_exact(&mut body).ok()?;
        let request = {
            let _one = lock(&self.reading);
            model::request(&model.model, thinking, &body)
        };
        drop(body);
        let (status, body) = match request {
            Err(why) => {
                let why = format!("not a conversation: {why}");
                (400, Answer::Whole(error(&why)))
            }
            Ok((request, pieces)) => match model::ask(&model, &request, pieces, place.stream) {
                Ok(answer) => (200, answer),
                Err(Failure::Server(why)) => (502, Answer::Whole(error(&why))),
                Err(Failure::Gone) => return None,
            },
        };
        Some(Reply {
            status,
            body,
            last: false,
            visit: Some(visit),
        })
    }

    /// Begins a request of the path `found`, if there is a place for it.
    fn visit(&self, found: String) -> Option<(Visit<'_>, Model, Option<Thinking>)> {
        let mut places = lock(&self.places);
        if places.asking == MAX_ASKING {
            return None;
        }
        let (model, thinking) = lock(&self.book).begin(&found)?;
        places.asking += 1;
        let server = self;
        Some((Visit { server, found }, model, thinking))
    }

    fn send(&self, stream: &TcpStream, reply: &mut Reply<'_>) -> io::Result<()> {
        let write = |bytes: &[u8]| {
            let until = Instant::now() + LIMIT;
            Timed { stream, until }.write_all(bytes)
        };
        let (kind, length) = match &reply.body {
            Answer::Whole(body) => (
                "application/json",
                format!("Content-Length: {}", body.len()),
            ),
            Answer::Pieces(_) => ("text/event-stream", "Transfer-Encoding: chunked".into()),
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {kind}\r\n{length}\r\n{}\r\n",
            reply.status,
            words(reply.status),
            if reply.last {
                "Connection: close\r\n"
            } else {
                ""
            }
        );
        let answer = match &mut reply.body {
            Answer::Whole(body) => return write(&[head.as_bytes(), body].concat()),
            Answer::Pieces(answer) => answer,
        };
        write(head.as_bytes())?;
        loop {
            let (events, more) = match answer.next() {
                Ok(Some(events)) => (events, true),
                Ok(None) => return write(b"0\r\n\r\n"),
                Err(Failure::Server(why)) => (pieces::failed(&why), false),
                Err(Failure::Gone) => return Err(io::ErrorKind::BrokenPipe.into()),
            };
            // Before the agent can ask again.
            if let (Some(name), Some(visit)) = (answer.thinking, &reply.visit) {
                lock(&self.book).thinks(&visit.found, name);
            }
            write(format!("{:x}\r\n{events}\r\n", events.len()).as_bytes())?;
            if !more {
                return write(b"0\r\n\r\n");
            }
        }
    }
}
