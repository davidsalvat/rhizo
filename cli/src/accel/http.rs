//! The broker's HTTP client: HTTP/1.1 written by hand over a TCP stream,
//! one request per connection, `Content-Length` bodies. It needs no new
//! dependency. It speaks plain `http://` only, to a local engine or a
//! local TLS-terminating proxy; HTTPS is left to a later change.

use rhizo_accel::frame::Failure;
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

/// POSTs `body` as JSON to `path` on `address`, with `bearer` as its
/// `Authorization`; the reply's JSON body. An unreachable or failing
/// server is [`Failure::DeviceLost`]; a request it refuses (4xx),
/// [`Failure::Refused`].
pub fn post(
    address: &str,
    path: &str,
    bearer: Option<&str>,
    body: &Value,
) -> Result<Value, Failure> {
    let body = body.to_string();
    let mut stream = TcpStream::connect(address).map_err(|_| Failure::DeviceLost)?;
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let auth = bearer.map_or(String::new(), |k| format!("Authorization: Bearer {k}\r\n"));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\n{auth}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Failure::DeviceLost)?;
    let mut reply = Vec::new();
    stream
        .read_to_end(&mut reply)
        .map_err(|_| Failure::DeviceLost)?;
    let (status, body) = response(&reply).ok_or(Failure::DeviceLost)?;
    match status {
        200 => serde_json::from_slice(body).map_err(|_| Failure::DeviceLost),
        400..=499 => Err(Failure::Refused),
        _ => Err(Failure::DeviceLost),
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
