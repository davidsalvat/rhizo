//! The model: where it listens, and one kept-alive connection to it.

use crate::http::{self, Answer, Failure};
use std::io::{self, BufReader, IoSlice, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Model {
    address: (Ipv4Addr, u16),
    path: String,
    connection: Option<BufReader<TcpStream>>,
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
            waited: Duration::ZERO,
        })
    }

    /// The answer to a request with `body`, sent again on a new connection
    /// if the first one is gone. Only a connection that gave a whole
    /// answer and nothing after it serves the next request.
    pub fn ask(&mut self, body: &[u8]) -> Result<Answer, Failure> {
        self.once(body).or_else(|why| match why {
            Failure::Lost(_) => self.once(body),
            bad => Err(bad),
        })
    }

    /// Closes the connection.
    pub fn disconnect(&mut self) {
        self.connection = None;
    }

    fn once(&mut self, body: &[u8]) -> Result<Answer, Failure> {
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
        let sent = Instant::now();
        send(connection.get_mut(), head.as_bytes(), body)?;
        let answer = http::read(&mut connection)?;
        self.waited += sent.elapsed();
        if connection.buffer().is_empty() {
            self.connection = Some(connection);
        }
        Ok(answer)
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
