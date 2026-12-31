//! The model: where it listens, and one kept-alive connection to it.

use crate::http::{self, Body, Failure, Head};
use std::io::{self, BufRead, BufReader, IoSlice, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Model {
    address: (Ipv4Addr, u16),
    path: String,
    connection: Option<BufReader<TcpStream>>,
    /// What is left of the last answer.
    body: Option<Body>,
    /// Time spent waiting for its answers.
    pub waited: Duration,
}

impl Model {
    /// The model at `url`, `http://IP:PORT` with a path or none, as
    /// `agent_loop.py` reads it.
    pub fn at(url: &str) -> Option<Self> {
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (ip, port) = match host.split_once(':') {
            Some((ip, port)) => (ip, port.parse().ok().filter(|p| *p != 0)?),
            None => (host, 80),
        };
        let mut path = format!("/{}", path.trim_matches('/'));
        if !path.ends_with("/v1") {
            path = format!("{}/v1", path.trim_end_matches('/'));
        }
        Some(Self {
            address: (ip.parse().ok()?, port),
            path: path + "/chat/completions",
            connection: None,
            body: None,
            waited: Duration::ZERO,
        })
    }

    /// The start of the answer to a request with `body`, sent again, once, on
    /// a new connection if the first one ends before any of an answer came:
    /// later it would be another answer. Only a connection that gave a whole
    /// answer and nothing after it serves the next request.
    pub fn ask(&mut self, body: &[u8]) -> Result<Head, Failure> {
        if self.body.is_some() {
            self.disconnect();
        }
        let sent = Instant::now();
        let head = self.once(body).or_else(|why| match why {
            Failure::Lost(_) => self.once(body),
            bad => Err(bad),
        });
        self.waited += sent.elapsed();
        head
    }

    /// Adds to `to` what came of the answer's body, waiting for some; `false`
    /// at its end.
    pub fn more(&mut self, to: &mut Vec<u8>) -> Result<bool, Failure> {
        let (Some(connection), Some(body)) = (&mut self.connection, &mut self.body) else {
            return Ok(false);
        };
        let asked = Instant::now();
        let more = body.more(connection, to).map_err(cut);
        self.waited += asked.elapsed();
        if more == Ok(false) && connection.buffer().is_empty() {
            self.body = None;
        } else if more != Ok(true) {
            self.disconnect();
        }
        more
    }

    /// The rest of the answer's body.
    pub fn whole(&mut self) -> Result<Vec<u8>, Failure> {
        let mut all = Vec::new();
        while self.more(&mut all)? {}
        Ok(all)
    }

    /// Closes the connection.
    pub fn disconnect(&mut self) {
        self.connection = None;
        self.body = None;
    }

    fn once(&mut self, body: &[u8]) -> Result<Head, Failure> {
        let mut connection = match self.connection.take() {
            Some(c) => c,
            None => {
                let stream = TcpStream::connect(self.address)?;
                let _ = stream.set_nodelay(true);
                BufReader::with_capacity(64 << 10, stream)
            }
        };
        let (ip, port) = self.address;
        let head = format!(
            "POST {} HTTP/1.1\r\nHost: {ip}:{port}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n",
            self.path,
            body.len()
        );
        send(connection.get_mut(), head.as_bytes(), body)?;
        if connection.fill_buf()?.is_empty() {
            return Err(http::closed());
        }
        let (head, body) = http::head(&mut connection).map_err(cut)?;
        self.connection = Some(connection);
        self.body = Some(body);
        Ok(head)
    }
}

/// `why`, once some of an answer came: it is not asked for again.
fn cut(why: Failure) -> Failure {
    match why {
        Failure::Lost(_) => Failure::bad("the answer was cut"),
        bad => bad,
    }
}

/// Sends `head` and `body` in one piece where it fits, `body` not copied.
fn send(to: &mut TcpStream, head: &[u8], body: &[u8]) -> io::Result<()> {
    let mut parts = [IoSlice::new(head), IoSlice::new(body)];
    let mut parts = &mut parts[..];
    while !parts.is_empty() {
        match to.write_vectored(parts) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut parts, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
