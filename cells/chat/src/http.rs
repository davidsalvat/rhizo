//! One answer of an HTTP/1.1 server, read within bounds.

use std::io::{self, BufRead, Read};

/// Most bytes of the status line and headers together, of the line before
/// a chunk, and of what follows the last one.
pub const HEAD: usize = 64 << 10;
/// Most bytes of a body.
pub const BODY: usize = 1 << 20;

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

/// An answer read whole.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// Its status line.
    pub status: Vec<u8>,
    pub body: Vec<u8>,
}

impl Answer {
    /// Whether the status is 200.
    pub fn ok(&self) -> bool {
        self.status.split(|b| *b == b' ').nth(1) == Some(b"200")
    }
}

/// The next answer from `from`, with a length or in chunks; without either
/// its body is empty.
pub fn read(from: &mut impl BufRead) -> Result<Answer, Failure> {
    let mut left = HEAD;
    let status = line(from, &mut left)?;
    let (mut length, mut chunked) = (0, false);
    loop {
        let header = line(from, &mut left)?;
        if header.is_empty() {
            break;
        }
        let Some(colon) = header.iter().position(|b| *b == b':') else {
            continue;
        };
        let (name, value) = (&header[..colon], header[colon + 1..].trim_ascii());
        if name.eq_ignore_ascii_case(b"content-length") {
            length = size(value, 10)?;
        }
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            chunked |= value.len() >= 7 && value[..7].eq_ignore_ascii_case(b"chunked");
        }
    }
    let mut body = Vec::new();
    if !chunked {
        take(from, length, &mut body)?;
        return Ok(Answer { status, body });
    }
    loop {
        let head = line(from, &mut { HEAD })?;
        let digits = head.split(|b| *b == b';').next().unwrap_or_default();
        let size = size(digits.trim_ascii(), 16)?;
        if size == 0 {
            break;
        }
        take(from, size, &mut body)?;
        if !line(from, &mut { HEAD })?.is_empty() {
            return Err(Failure::bad("the answer has a chunk of another size"));
        }
    }
    let mut left = HEAD;
    while !line(from, &mut left)?.is_empty() {}
    Ok(Answer { status, body })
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

fn too_long() -> Failure {
    Failure::bad(format!("the answer is longer than {} MiB", BODY >> 20))
}

fn closed() -> Failure {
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

/// The next `n` bytes, after what `body` has.
fn take(from: &mut impl BufRead, n: usize, body: &mut Vec<u8>) -> Result<(), Failure> {
    if body.len() + n > BODY {
        return Err(too_long());
    }
    match from.by_ref().take(n as u64).read_to_end(body)? == n {
        true => Ok(()),
        false => Err(closed()),
    }
}
