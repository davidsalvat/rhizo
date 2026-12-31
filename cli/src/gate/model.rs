//! What goes to a model server and what comes back: both written anew, with
//! what the gate knows of them and nothing else.

use super::book::Model;
use super::pieces::{Chunks, Pieces, Thinking, too_long};
use crate::proxy::While;
use crate::web::http::Head;
use serde::de::{Error as _, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

/// Most bytes of an answer: what the agents read.
pub const MAX_ANSWER: u64 = 1 << 20;
/// How long a server may take to accept a connection, and each part of a
/// request.
const CONNECT: Duration = Duration::from_secs(10);
/// How long it may take to answer: a model on a CPU thinks for minutes.
const ANSWER: Duration = Duration::from_secs(60 * 60);
/// Most characters of what a server says is wrong.
const MAX_WHY: usize = 300;

/// A model server of this computer or its network: `http://IP:PORT` with a
/// path or none, as it was given.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Server(String);

impl Server {
    pub fn new(url: String) -> Result<Self, String> {
        let server = Server(url);
        match server.parts() {
            Some(_) => Ok(server),
            None => Err(format!("`{}` is no http://IP:PORT", server.0)),
        }
    }

    pub fn address(&self) -> SocketAddrV4 {
        self.parts().expect("checked when it was made").0
    }

    /// The path of `what` there, beside its `/v1`.
    pub fn path(&self, what: &str) -> String {
        self.parts().expect("checked when it was made").1 + what
    }

    /// Where it is, and the path that its interfaces are under.
    fn parts(&self) -> Option<(SocketAddrV4, String)> {
        let rest = self.0.strip_prefix("http://")?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (ip, port) = host.split_once(':')?;
        let ip = match ip {
            "localhost" | "0.0.0.0" => Ipv4Addr::LOCALHOST,
            ip => ip.parse().ok()?,
        };
        let port = port.parse().ok().filter(|&p| p != 0)?;
        // It goes in the first line of a request.
        if !path.bytes().all(|b| b.is_ascii_graphic()) || path.contains(['?', '#']) {
            return None;
        }
        // As the agents read it.
        let path = path.trim_matches('/');
        let path = match path.strip_suffix("v1") {
            Some(before) if before.is_empty() || before.ends_with('/') => before,
            _ => path,
        };
        let path = match path.trim_end_matches('/') {
            "" => String::new(),
            path => format!("/{path}"),
        };
        Some((SocketAddrV4::new(ip, port), path))
    }
}

impl<'de> Deserialize<'de> for Server {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Server::new(String::deserialize(from)?).map_err(D::Error::custom)
    }
}

/// A text as it was written, also one with half a surrogate pair, which a
/// tool can print.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Text(Box<RawValue>);

impl Text {
    /// It as it was written, without its quotes.
    pub fn inside(&self) -> &str {
        let text = self.0.get();
        &text[1..text.len() - 1]
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(from)?;
        match raw.get().starts_with('"') {
            true => Ok(Text(raw)),
            false => Err(D::Error::custom("not a text")),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Function,
}

#[derive(Debug, Serialize, Deserialize)]
struct Message {
    role: Role,
    #[serde(default)]
    content: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<Call>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<Text>,
    /// What a model thought before its calls, which it gets back with them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning: Option<Text>,
    /// The same, for a server that has this name for it.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<Text>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Call {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Text>,
    #[serde(default, rename = "type")]
    kind: Kind,
    function: Called,
}

impl Call {
    pub fn new(id: Option<Text>, name: Text, arguments: Option<Box<RawValue>>) -> Self {
        let kind = Kind::Function;
        let function = Called { name, arguments };
        Self { id, kind, function }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Called {
    name: Text,
    /// A text of JSON; some servers give the JSON itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arguments: Option<Box<RawValue>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Tool {
    #[serde(default, rename = "type")]
    kind: Kind,
    function: Offered,
}

#[derive(Debug, Serialize, Deserialize)]
struct Offered {
    name: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parameters: Option<Box<RawValue>>,
}

/// What the gate reads of an agent's request.
#[derive(Debug, Deserialize)]
struct Asked {
    messages: Vec<Message>,
    #[serde(default)]
    tools: Option<Vec<Tool>>,
    /// It takes its answer in pieces.
    #[serde(default)]
    stream: bool,
}

/// What a server gets.
#[derive(Debug, Serialize)]
struct Ask<'a> {
    model: &'a str,
    messages: &'a [Message],
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [Tool]>,
    stream: bool,
}

/// What the gate reads of an answer, and what it gives.
#[derive(Debug, Serialize, Deserialize)]
struct Replied<M> {
    choices: Vec<Choice<M>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Choice<M> {
    message: M,
}

#[derive(Debug, Deserialize)]
struct Said {
    #[serde(default)]
    content: Option<Text>,
    #[serde(default)]
    tool_calls: Option<Vec<Call>>,
}

/// The request to `model` for what an agent asks in `body`, and whether the
/// agent takes the answer in pieces. The server has the name `thinking` for
/// what the model thought.
pub fn request(
    model: &str,
    thinking: Option<Thinking>,
    body: &[u8],
) -> Result<(Vec<u8>, bool), String> {
    let mut asked: Asked = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    for message in &mut asked.messages {
        match thinking {
            Some(Thinking::Reasoning) => {}
            Some(Thinking::ReasoningContent) => {
                message.reasoning_content = message.reasoning.take();
            }
            None => message.reasoning = None,
        }
    }
    let ask = Ask {
        model,
        messages: &asked.messages,
        tools: asked.tools.as_deref().filter(|t| !t.is_empty()),
        stream: asked.stream,
    };
    let request = serde_json::to_vec(&ask).map_err(|e| e.to_string())?;
    Ok((request, asked.stream))
}

/// The answer an agent gets for the server's `body`.
fn answer(body: &[u8]) -> Result<Vec<u8>, String> {
    let bad = |_| "the model server's answer is not one";
    let answer: Replied<Said> = serde_json::from_slice(body).map_err(bad)?;
    let said = answer.choices.into_iter().next();
    let said = said.ok_or("the model server's answer is empty")?.message;
    let message = Message {
        role: Role::Assistant,
        content: said.content,
        tool_calls: said.tool_calls,
        tool_call_id: None,
        reasoning: None,
        reasoning_content: None,
    };
    let answer = Replied {
        choices: vec![Choice { message }],
    };
    serde_json::to_vec(&answer).map_err(|e| e.to_string())
}

/// What a server that refused says is wrong, if it says.
pub fn why(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Refusal {
        error: Why,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Why {
        Of { message: String },
        Text(String),
        Other(IgnoredAny),
    }
    match serde_json::from_slice::<Refusal>(body).ok()?.error {
        Why::Of { message } | Why::Text(message) => Some(message.chars().take(MAX_WHY).collect()),
        Why::Other(_) => None,
    }
}

/// Why an agent gets no answer.
#[derive(Debug)]
pub enum Failure {
    /// The agent is gone: there is nobody to tell.
    Gone,
    Server(String),
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Failure::Server(why)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::BrokenPipe => Failure::Gone,
            _ => Failure::Server(silent(&e)),
        }
    }
}

fn silent(e: &io::Error) -> String {
    format!("the model server does not answer: {e}")
}

/// An answer for an agent.
pub enum Answer<'a> {
    Whole(Vec<u8>),
    /// As it comes.
    Pieces(Pieces<'a>),
}

/// Sends `request` to the server of `model` and waits for its answer while
/// `agent` is there: a server learns that nobody wants it any more by its
/// connection, which closes with the answer. The agent takes it in `pieces`,
/// or whole.
pub fn ask<'a>(
    model: &Model,
    request: &[u8],
    pieces: bool,
    agent: &'a TcpStream,
) -> Result<Answer<'a>, Failure> {
    let address = model.server.address();
    let path = model.server.path("/v1/chat/completions");
    let server = TcpStream::connect_timeout(&address.into(), CONNECT).map_err(|e| silent(&e))?;
    let _ = server.set_nodelay(true);
    // HTTP/1.0: the connection ends with the answer.
    let head = format!(
        "POST {path} HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n",
        request.len()
    );
    let mut to = While(&server, CONNECT, || Ok(CONNECT));
    to.write_all(head.as_bytes()).map_err(|e| silent(&e))?;
    to.write_all(request).map_err(|e| silent(&e))?;
    let mut from = BufReader::new(Awaited {
        server,
        agent,
        until: Instant::now() + ANSWER,
    });
    let head = Head::read(&mut from)?;
    let head = head.ok_or("the model server's answer has too long a head".to_string())?;
    let status = head.status().ok_or("it is no model server".to_string())?;
    let is = |name, value: &str| {
        let has = head.header(name).unwrap_or_default();
        let has = has.split(';').next().unwrap_or_default().trim();
        has.eq_ignore_ascii_case(value)
    };
    let mut from: Box<dyn BufRead + 'a> = match is("transfer-encoding", "chunked") {
        true => Box::new(BufReader::new(Chunks::of(from))),
        false => Box::new(from),
    };
    if status == 200 && pieces && is("content-type", "text/event-stream") {
        return Ok(Answer::Pieces(Pieces::events(from)));
    }
    let mut body = Vec::new();
    let length = head.header("content-length").and_then(|l| l.parse().ok());
    let most = length.unwrap_or(u64::MAX).min(MAX_ANSWER + 1);
    from.by_ref().take(most).read_to_end(&mut body)?;
    if body.len() as u64 > MAX_ANSWER {
        return Err(too_long());
    }
    match status {
        200 if pieces => Ok(Answer::Pieces(Pieces::whole(body))),
        200 => Ok(Answer::Whole(answer(&body)?)),
        _ => {
            let why = why(&body).map_or(String::new(), |why| format!(": {why}"));
            Err(format!("the model server answered {status}{why}").into())
        }
    }
}

/// What a server sends, for as long as `agent` waits for it: once it is gone,
/// reading is a broken pipe.
struct Awaited<'a> {
    server: TcpStream,
    agent: &'a TcpStream,
    until: Instant,
}

impl Read for Awaited<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let fd = |stream: &TcpStream, events| libc::pollfd {
                fd: stream.as_raw_fd(),
                events,
                revents: 0,
            };
            let mut both = [
                fd(&self.server, libc::POLLIN),
                fd(self.agent, libc::POLLRDHUP),
            ];
            let left = self.until.saturating_duration_since(Instant::now());
            // SAFETY: `both` is two entries, writable through the call.
            match unsafe { libc::poll(both.as_mut_ptr(), 2, left.as_millis() as i32) } {
                0 => return Err(io::ErrorKind::TimedOut.into()),
                -1 => match io::Error::last_os_error() {
                    e if e.kind() == io::ErrorKind::Interrupted => continue,
                    e => return Err(e),
                },
                _ if both[1].revents != 0 => return Err(io::ErrorKind::BrokenPipe.into()),
                _ => return self.server.read(buf),
            }
        }
    }
}
