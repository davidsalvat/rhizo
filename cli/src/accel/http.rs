//! The broker's HTTP client: HTTP/1.1 written by hand over a TCP stream,
//! one request per connection, `Content-Length` bodies. It needs no new
//! dependency. It speaks plain `http://` only, to a local engine or a
//! local TLS-terminating proxy; HTTPS is left to a later change.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(120);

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
/// `Authorization`; the reply's JSON body.
pub fn post(address: &str, path: &str, bearer: Option<&str>, body: &Value) -> Result<Value, Error> {
    let auth = bearer.map_or(String::new(), |k| format!("Authorization: Bearer {k}\r\n"));
    let body = body.to_string();
    let head = format!(
        "{auth}Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    exchange(address, &format!("POST {path}"), &head, &body)
}

/// The JSON at `path` on `address`.
pub fn get(address: &str, path: &str) -> Result<Value, Error> {
    exchange(address, &format!("GET {path}"), "", "")
}

/// Sends the request `line` with the headers `head` and `body`; the
/// reply's JSON body.
fn exchange(address: &str, line: &str, head: &str, body: &str) -> Result<Value, Error> {
    let mut stream = TcpStream::connect(address).map_err(|_| Error::NoAnswer)?;
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let request =
        format!("{line} HTTP/1.1\r\nHost: {address}\r\n{head}Connection: close\r\n\r\n{body}");
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Error::NoAnswer)?;
    let mut reply = Vec::new();
    stream
        .read_to_end(&mut reply)
        .map_err(|_| Error::NoAnswer)?;
    let (status, body) = response(&reply).ok_or(Error::NoAnswer)?;
    match status {
        200 => serde_json::from_slice(body).map_err(|_| Error::NoAnswer),
        _ => Err(Error::Status(status)),
    }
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
