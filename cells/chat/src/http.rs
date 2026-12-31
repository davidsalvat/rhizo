//! Answers of an HTTP/1.1 server, read within bounds and as they come.

use std::io::{self, BufRead, Read};

/// Most bytes of the status line and headers together, of the line before
/// a chunk, and of what follows the last one.
pub const HEAD: usize = 64 << 10;
/// Most bytes of an answer, without what wraps its pieces.
pub const BODY: usize = 1 << 20;
/// The same with it, some 200 bytes for a word.
const WRAPPED: usize = 64 << 20;

/// Why there is no answer, in the words the chat shows.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The connection is gone: the request may be sent again on a new one.
    Lost(Vec<u8>),
    /// What came is no answer, or is past a bound.
    Bad(Vec<u8>),
}

impl Failure {
    pub fn bad(why: impl Into<Vec<u8>>) -> Self {
        Failure::Bad(why.into())
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Lost(crate::errors::text(&e).into())
    }
}

/// The start of an answer.
#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    /// Its status line.
    pub status: Vec<u8>,
    /// Its body is a stream of events.
    pub events: bool,
}

impl Head {
    /// Whether the status is 200.
    pub fn ok(&self) -> bool {
        self.status.split(|b| *b == b' ').nth(1) == Some(b"200")
    }
}

/// What is left to read of a body, with a length or in chunks; without either
/// it is empty.
#[derive(Debug, PartialEq, Eq)]
pub struct Body {
    chunked: bool,
    /// Bytes left of the length, or of the chunk.
    left: usize,
    /// The end of a chunk's line is still to come.
    within: bool,
    /// The most that may still come in more chunks.
    room: usize,
}

/// The start of the next answer from `from`, and its body, still to be read.
pub fn head(from: &mut impl BufRead) -> Result<(Head, Body), Failure> {
    let mut left = HEAD;
    let status = line(from, &mut left)?;
    let (mut length, mut chunked, mut events) = (0, false, false);
    loop {
        let header = line(from, &mut left)?;
        if header.is_empty() {
            break;
        }
        let Some(colon) = header.iter().position(|b| *b == b':') else {
            continue;
        };
        let (name, value) = (&header[..colon], header[colon + 1..].trim_ascii());
        let starts = |with: &[u8]| {
            let start = value.get(..with.len());
            start.is_some_and(|v| v.eq_ignore_ascii_case(with))
        };
        if name.eq_ignore_ascii_case(b"content-length") {
            length = size(value, 10)?;
        }
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            chunked |= starts(b"chunked");
        }
        if name.eq_ignore_ascii_case(b"content-type") {
            events = starts(b"text/event-stream");
        }
    }
    let body = Body {
        chunked,
        left: if chunked { 0 } else { length },
        within: false,
        room: if events { WRAPPED } else { BODY },
    };
    Ok((Head { status, events }, body))
}

impl Body {
    /// Adds to `to` what is there of the body, waiting for some; `false` at
    /// its end.
    pub fn more(&mut self, from: &mut impl BufRead, to: &mut Vec<u8>) -> Result<bool, Failure> {
        if self.left == 0 {
            if !self.chunked {
                return Ok(false);
            }
            if self.within && !line(from, &mut { HEAD })?.is_empty() {
                return Err(Failure::bad("the answer has a chunk of another size"));
            }
            let head = line(from, &mut { HEAD })?;
            let digits = head.split(|b| *b == b';').next().unwrap_or_default();
            self.left = size(digits.trim_ascii(), 16)?;
            self.within = true;
            self.room = self.room.checked_sub(self.left).ok_or_else(too_long)?;
            if self.left == 0 {
                self.chunked = false;
                let mut left = HEAD;
                while !line(from, &mut left)?.is_empty() {}
                return Ok(false);
            }
        }
        let there = from.fill_buf()?;
        if there.is_empty() {
            return Err(closed());
        }
        let n = there.len().min(self.left);
        to.extend_from_slice(&there[..n]);
        from.consume(n);
        self.left -= n;
        Ok(true)
    }
}

/// A size in `digits` of base `radix`, within [`BODY`].
fn size(digits: &[u8], radix: u32) -> Result<usize, Failure> {
    let mut size = 0;
    for d in digits {
        let Some(d) = char::from(*d).to_digit(radix) else {
            return Err(Failure::bad("the answer has a size that is no number"));
        };
        // Past the bound it stays there, however many digits follow.
        size = (size * radix as usize + d as usize).min(BODY + 1);
    }
    match (digits.is_empty(), size > BODY) {
        (true, _) => Err(Failure::bad("the answer has a size that is no number")),
        (_, true) => Err(too_long()),
        _ => Ok(size),
    }
}

pub fn too_long() -> Failure {
    Failure::bad(format!("the answer is longer than {} MiB", BODY >> 20))
}

pub fn closed() -> Failure {
    Failure::Lost(b"the model closed the connection".into())
}

/// The next line, without its CRLF, taken from the `left` bytes.
fn line(from: &mut impl BufRead, left: &mut usize) -> Result<Vec<u8>, Failure> {
    let mut out = Vec::new();
    while !out.ends_with(b"\r\n") {
        let more = from
            .by_ref()
            .take(*left as u64 + 1)
            .read_until(b'\n', &mut out)?;
        if more == 0 {
            return Err(closed());
        }
        let Some(rest) = left.checked_sub(more) else {
            let why = format!("the answer has more than {} KiB of headers", HEAD >> 10);
            return Err(Failure::bad(why));
        };
        *left = rest;
    }
    out.truncate(out.len() - 2);
    Ok(out)
}
