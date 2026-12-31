//! HTTP/1.1 as `rhizo web` needs it (design D3 of `add-web-chat`): one
//! request per connection, and nothing in it looked at before it is needed.

use super::wire::Wire;
use serde_json::Value;
use std::borrow::Cow;
use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

pub const MAX_HEAD: usize = 16 << 10;
/// A message of 64 KiB, escaped.
pub const MAX_BODY: usize = 128 << 10;

/// With every reply: the page runs and loads its own files only, talks to
/// this server only and is shown in no other, and nothing of it is kept or
/// told elsewhere (design D7).
const HEADERS: &str = "Connection: close\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
    font-src 'self'; img-src blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'; trusted-types 'none'\r\n\
    X-Content-Type-Options: nosniff\r\n\
    Referrer-Policy: no-referrer\r\n\
    Cache-Control: no-store\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Cross-Origin-Opener-Policy: same-origin\r\n";

/// The head of a request, as it came.
pub struct Head(String);

impl Head {
    /// Reads one, `None` if it is longer than [`MAX_HEAD`]; an error if it
    /// did not come whole, or is no text.
    pub fn read(from: &mut impl BufRead) -> io::Result<Option<Head>> {
        let mut head = Vec::new();
        loop {
            let start = head.len();
            let left = (MAX_HEAD - start) as u64;
            from.by_ref().take(left).read_until(b'\n', &mut head)?;
            match &head[start..] {
                b"\r\n" | b"\n" => break,
                line if line.ends_with(b"\n") => {}
                _ if head.len() == MAX_HEAD => return Ok(None),
                _ => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        let text = String::from_utf8(head).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Some(Head(text)))
    }

    /// Its method, its path and what follows the `?`.
    pub fn request(&self) -> Option<(&str, &str, &str)> {
        let mut words = self.0.lines().next()?.split(' ');
        let (method, target, version) = (words.next()?, words.next()?, words.next()?);
        if words.next().is_some() || !version.starts_with("HTTP/1.") {
            return None;
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Some((method, path, query))
    }

    /// The status, of the head of a reply.
    pub fn status(&self) -> Option<u16> {
        let (version, rest) = self.0.lines().next()?.split_once(' ')?;
        let status = rest.split(' ').next()?.parse().ok()?;
        version.starts_with("HTTP/1.").then_some(status)
    }

    /// The value of header `name`, if it is there once.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers(name);
        values.next().filter(|_| values.next().is_none())
    }

    /// Whether header `name` is there, once or more.
    pub fn has(&self, name: &str) -> bool {
        self.headers(name).next().is_some()
    }

    fn headers(&self, name: &str) -> impl Iterator<Item = &str> {
        self.0.lines().skip(1).filter_map(move |line| {
            let (of, value) = line.split_once(':')?;
            of.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// The JSON after `head`, or the status that refuses it; an error if it did
/// not come whole.
pub fn body(head: &Head, from: &mut impl Read) -> io::Result<Result<Value, u16>> {
    let len = head
        .header("content-length")
        .filter(|l| l.bytes().all(|b| b.is_ascii_digit()));
    // Digits that are no number are too many.
    let len = match len.map(|l| l.parse().unwrap_or(usize::MAX)) {
        None => return Ok(Err(400)),
        Some(len) if len > MAX_BODY => return Ok(Err(413)),
        Some(len) => len,
    };
    let mut bytes = vec![0; len];
    from.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes).map_err(|_| 400))
}

pub enum Reply {
    Whole {
        status: u16,
        kind: &'static str,
        cookie: Option<String>,
        body: Cow<'static, [u8]>,
    },
    /// Lines of JSON, each sent as it comes, until there are no more.
    Lines(Box<dyn Iterator<Item = String> + Send>),
}

impl Reply {
    pub fn whole(status: u16, kind: &'static str, body: impl Into<Cow<'static, [u8]>>) -> Self {
        Reply::Whole {
            status,
            kind,
            cookie: None,
            body: body.into(),
        }
    }

    /// `status` and its words.
    pub fn status(status: u16) -> Self {
        Reply::whole(status, "text/plain", words(status).as_bytes())
    }

    pub fn with_cookie(mut self, value: String) -> Self {
        if let Reply::Whole { cookie, .. } = &mut self {
            *cookie = Some(value);
        }
        self
    }

    /// Sends it, lines only while it `goes_on`. A client that takes longer
    /// than `limit` over a part is given up.
    pub fn send(
        self,
        wire: &mut Wire,
        limit: Duration,
        goes_on: impl Fn() -> bool,
    ) -> io::Result<()> {
        let mut part = |bytes: &[u8]| {
            wire.until(Instant::now() + limit);
            wire.write_all(bytes)
        };
        match self {
            Reply::Whole {
                status,
                kind,
                cookie,
                body,
            } => {
                let cookie = cookie.map_or(String::new(), |c| format!("Set-Cookie: {c}\r\n"));
                let head = format!(
                    "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                     {cookie}{HEADERS}\r\n",
                    words(status),
                    body.len()
                );
                part(&[head.as_bytes(), &body].concat())
            }
            Reply::Lines(lines) => {
                part(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n{HEADERS}\r\n"
                    )
                    .as_bytes(),
                )?;
                for line in lines.take_while(|_| goes_on()) {
                    part(format!("{line}\n").as_bytes())?;
                }
                Ok(())
            }
        }
    }
}

pub fn words(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Service Unavailable",
    }
}
