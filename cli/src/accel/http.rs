//! The broker's HTTP client: HTTP/1.1 written by hand over a TCP stream,
//! one request per connection, `Content-Length` bodies. It needs no new
//! dependency. It speaks plain `http://` only, to a local engine or a
//! local TLS-terminating proxy; HTTPS is left to a later change.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// How long one call may take, from its connection to its answer's last
/// byte.
const TIMEOUT: Duration = Duration::from_secs(120);
/// The longest answer that is read.
const REPLY_MAX: u64 = 16 << 20;

/// When a call that starts now must have ended.
pub fn in_time() -> Instant {
    Instant::now() + TIMEOUT
}

/// A connection whose reads and writes all end by `until`.
pub struct Timed<'a> {
    pub stream: &'a TcpStream,
    pub until: Instant,
}

/// The time left until `until`; an error if there is none.
fn left(until: Instant) -> std::io::Result<Duration> {
    let left = until.saturating_duration_since(Instant::now());
    match left.is_zero() {
        true => Err(std::io::ErrorKind::TimedOut.into()),
        false => Ok(left),
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(left(self.until)?))?;
        self.stream.read(buf)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(left(self.until)?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

/// `host:port` of an `http://host:port` URL.
pub fn address(url: &str) -> Result<String, String> {
    Ok(url
        .strip_prefix("http://")
        .ok_or_else(|| format!("{url}: only http://host:port is supported"))?
        .trim_end_matches('/')
        .to_string())
}

/// Why a request got no JSON answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The server answered with this status, not 200.
    Status(u16),
    /// It could not be reached, or its answer read.
    NoAnswer,
}

/// POSTs `body` as JSON to `path` on `address`, with `bearer` as its
/// `Authorization`; the reply's JSON body, if it is whole by `until`.
pub fn post(
    address: &str,
    path: &str,
    bearer: Option<&str>,
    body: &Value,
    until: Instant,
) -> Result<Value, Error> {
    let auth = bearer.map_or(String::new(), |k| format!("Authorization: Bearer {k}\r\n"));
    let body = body.to_string();
    let head = format!(
        "{auth}Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    exchange(address, &format!("POST {path}"), &head, &body, until)
}

/// The JSON at `path` on `address`, if it is whole by `until`.
pub fn get(address: &str, path: &str, until: Instant) -> Result<Value, Error> {
    exchange(address, &format!("GET {path}"), "", "", until)
}

/// Sends the request `line` with the headers `head` and `body`; the
/// reply's JSON body.
fn exchange(
    address: &str,
    line: &str,
    head: &str,
    body: &str,
    until: Instant,
) -> Result<Value, Error> {
    let head = format!("{line} HTTP/1.1\r\nHost: {address}\r\n{head}Connection: close\r\n\r\n");
    let reply = talk(address, &head, body, until).map_err(|_| Error::NoAnswer)?;
    let (status, body) = response(&reply).ok_or(Error::NoAnswer)?;
    match status {
        200 => serde_json::from_slice(body).map_err(|_| Error::NoAnswer),
        _ => Err(Error::Status(status)),
    }
}

/// What the server at `address` answers to `head` and `body` by `until`;
/// cut at [`REPLY_MAX`], and then no JSON.
fn talk(address: &str, head: &str, body: &str, until: Instant) -> std::io::Result<Vec<u8>> {
    let mut last = std::io::ErrorKind::AddrNotAvailable.into();
    for address in address.to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, left(until)?) {
            Ok(stream) => {
                let mut stream = Timed {
                    stream: &stream,
                    until,
                };
                // Not joined: a body may be a long transcript, held twice
                // already.
                stream.stream.set_nodelay(true)?;
                stream.write_all(head.as_bytes())?;
                stream.write_all(body.as_bytes())?;
                let mut reply = Vec::new();
                stream.take(REPLY_MAX).read_to_end(&mut reply)?;
                return Ok(reply);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The status and body of an HTTP/1.1 response with its body whole.
fn response(bytes: &[u8]) -> Option<(u16, &[u8])> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).ok()?;
    let status = head.split(' ').nth(1)?.parse().ok()?;
    Some((status, &bytes[end + 4..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A server that does `f` with each connection it gets.
    fn server(f: impl Fn(TcpStream) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || listener.incoming().flatten().for_each(f));
        address
    }

    /// Design D3 of `broker-provider-calls`: the limit is the whole call's,
    /// not each read's or write's.
    #[test]
    fn accel_http_a_call_ends_in_time() {
        let drips = server(|mut s| {
            while s.write_all(b"H").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let reads_nothing = server(|s| {
            std::thread::sleep(Duration::from_secs(60));
            drop(s);
        });
        let large = Value::from("x".repeat(32 << 20));
        for (address, body) in [(drips, Value::Null), (reads_nothing, large)] {
            let (send, got) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let until = Instant::now() + Duration::from_millis(300);
                send.send(post(&address, "/", None, &body, until))
            });
            let answer = got.recv_timeout(Duration::from_secs(30));
            assert_eq!(answer.expect("cut off"), Err(Error::NoAnswer));
        }
    }

    /// An answer without end is cut, not kept.
    #[test]
    fn accel_http_reads_so_much() {
        let sent = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&sent);
        let endless = server(move |mut s| {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n[");
            while s.write_all(&[b' '; 1 << 16]).is_ok() {
                count.fetch_add(1 << 16, Ordering::Relaxed);
            }
        });
        let until = Instant::now() + Duration::from_secs(10);
        assert_eq!(get(&endless, "/", until), Err(Error::NoAnswer));
        // The socket's buffers hold some more.
        assert!(sent.load(Ordering::Relaxed) < 3 * REPLY_MAX);
    }

    #[test]
    fn accel_http_reads_whole_responses() {
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(response(reply), Some((200, &b"{}"[..])));
        assert_eq!(
            response(b"HTTP/1.1 400 Bad Request\r\n\r\n"),
            Some((400, &b""[..]))
        );
        assert_eq!(response(b"HTTP/1.1 200 OK\r\n"), None);
        assert_eq!(response(b"garbage\r\n\r\n"), None);
    }
}
