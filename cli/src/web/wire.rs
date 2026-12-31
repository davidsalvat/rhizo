//! A connection of the page's server, with TLS on a local network (design D5
//! of `add-web-chat`) and without on this computer.

use rustls::{ServerConfig, ServerConnection};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Instant;

/// Reads from `stream` and writes to it until `by`, however little comes at
/// a time.
struct Timed<'a> {
    stream: &'a TcpStream,
    by: Instant,
}

pub struct Wire<'a> {
    under: Timed<'a>,
    tls: Option<ServerConnection>,
}

impl<'a> Wire<'a> {
    /// `stream` until `by`, with TLS if there is a `config`. The handshake
    /// comes with the first read, in the same time.
    pub fn new(
        stream: &'a TcpStream,
        config: Option<&Arc<ServerConfig>>,
        by: Instant,
    ) -> io::Result<Self> {
        let tls = config.map(|c| ServerConnection::new(Arc::clone(c)));
        Ok(Wire {
            under: Timed { stream, by },
            tls: tls.transpose().map_err(io::Error::other)?,
        })
    }

    /// It goes on until `by` now.
    pub fn until(&mut self, by: Instant) {
        self.under.by = by;
    }

    /// Says that nothing more comes, so that who reads tells the end from a
    /// connection cut.
    pub fn end(&mut self) -> io::Result<()> {
        if let Some(tls) = &mut self.tls {
            tls.send_close_notify();
            while tls.wants_write() {
                tls.write_tls(&mut self.under)?;
            }
        }
        Ok(())
    }
}

impl Timed<'_> {
    fn left(&self) -> io::Result<std::time::Duration> {
        let left = self.by.saturating_duration_since(Instant::now());
        match left.is_zero() {
            true => Err(io::ErrorKind::TimedOut.into()),
            false => Ok(left),
        }
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buf)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Read for Wire<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.tls {
            Some(tls) => rustls::Stream::new(tls, &mut self.under).read(buf),
            None => self.under.read(buf),
        }
    }
}

impl Write for Wire<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.tls {
            Some(tls) => rustls::Stream::new(tls, &mut self.under).write(buf),
            None => self.under.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.tls {
            Some(tls) => rustls::Stream::new(tls, &mut self.under).flush(),
            None => self.under.flush(),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::web::lan;
    use std::net::{Ipv4Addr, TcpListener};
    use std::time::Duration;

    /// Answers one connection: `len` bytes to a line, or the error.
    fn serve(tls: Option<Arc<ServerConfig>>, limit: Duration, len: usize) -> Served {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let at = listener.local_addr().unwrap();
        let thread = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut wire = Wire::new(&stream, tls.as_ref(), Instant::now() + limit)?;
            let mut line = String::new();
            io::BufRead::read_line(&mut io::BufReader::new(&mut wire), &mut line)?;
            wire.until(Instant::now() + limit);
            wire.write_all(&vec![b'x'; len])?;
            wire.end()?;
            Ok(line)
        });
        (TcpStream::connect(at).unwrap(), thread)
    }
    type Served = (TcpStream, std::thread::JoinHandle<io::Result<String>>);

    pub fn config() -> Arc<ServerConfig> {
        static MADE: std::sync::OnceLock<Arc<ServerConfig>> = std::sync::OnceLock::new();
        let made = MADE.get_or_init(|| {
            let path = std::env::temp_dir().join(format!("rhizo-wire-{}", std::process::id()));
            let now = std::time::SystemTime::now();
            let made = lan::certificate(&path, Ipv4Addr::LOCALHOST, now).unwrap();
            // Its client trusts the file's certificate, and no other.
            let _ = CERTIFICATE.set(made.der);
            std::fs::remove_file(&path).unwrap();
            made.config
        });
        Arc::clone(made)
    }
    static CERTIFICATE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

    pub fn client(stream: TcpStream) -> impl Read + Write + use<> {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CERTIFICATE.get().unwrap().clone().into())
            .unwrap();
        let provider = Arc::clone(config().crypto_provider());
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = std::net::IpAddr::from(Ipv4Addr::LOCALHOST).into();
        let connection = rustls::ClientConnection::new(Arc::new(client), name).unwrap();
        rustls::StreamOwned::new(connection, stream)
    }

    const LONG: Duration = Duration::from_secs(60);

    /// The same goes both ways with TLS and without, longer than what either
    /// holds, and ends as a whole.
    #[test]
    fn both_say_the_same() {
        let len = 3 << 20;
        for tls in [None, Some(config())] {
            let with = tls.is_some();
            let (stream, served) = serve(tls, LONG, len);
            let mut to: Box<dyn ReadWrite> = match with {
                true => Box::new(client(stream)),
                false => Box::new(stream),
            };
            to.write_all(b"hello\n").unwrap();
            let mut got = Vec::new();
            // TLS cut short is an error here.
            to.read_to_end(&mut got).unwrap();
            assert!(got.len() == len && got.iter().all(|b| *b == b'x'));
            assert_eq!(served.join().unwrap().unwrap(), "hello\n");
        }
    }
    trait ReadWrite: Read + Write {}
    impl<T: Read + Write> ReadWrite for T {}

    /// Spec `web-chat`, "Without TLS": what is said is not taken as said.
    #[test]
    fn plain_http_gets_nothing() {
        let (mut stream, served) = serve(Some(config()), LONG, 100);
        stream.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        assert!(served.join().unwrap().is_err());
        let mut got = Vec::new();
        let _ = stream.read_to_end(&mut got);
        // At most TLS's word that it did not understand.
        assert!(got.len() <= 7, "{got:?}");
    }

    /// One that says nothing, or a byte at a time, is given up in time.
    #[test]
    fn a_slow_handshake_ends() {
        for says in [false, true] {
            let (mut stream, served) = serve(Some(config()), Duration::from_millis(300), 1);
            // A record of a handshake that promises more.
            let mut bytes = [22, 3, 1, 1, 0].into_iter().chain(std::iter::repeat(1));
            while !served.is_finished() {
                if says {
                    let _ = stream.write_all(&[bytes.next().unwrap()]);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(served.join().unwrap().is_err());
        }
    }
}
