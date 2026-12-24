//! The process that serves (change `confine-package-proxy`): this program
//! again, started by [`super::parent`]. It holds the listening socket and
//! two sockets to its parent, one for orders and what it says, one it gets
//! its connections by.

use super::{FILES, INDEX, Inner, Order, Say, Start, clipped, origin};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use ureq::Error;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, RustlsConnector, Transport,
};

/// Where the child says things to its parent.
#[derive(Debug, Clone)]
pub struct Voice(Arc<Mutex<UnixStream>>);

impl Voice {
    /// Says `what`; without a parent to hear it the process ends.
    pub fn say(&self, what: &Say) {
        let to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tell(&to, what);
    }
}

fn tell(mut to: &UnixStream, what: &Say) {
    let said = serde_json::to_string(what)
        .map_err(io::Error::from)
        .and_then(|line| to.write_all(format!("{line}\n").as_bytes()));
    if said.is_err() {
        std::process::exit(1);
    }
}

/// Closes what this process was not given; the parent's own descriptors
/// close at `exec`, one it was itself started with may not.
fn keep_only(given: &[RawFd]) -> io::Result<()> {
    let open: Vec<RawFd> = std::fs::read_dir("/proc/self/fd")?
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    for fd in open {
        if fd > 2 && !given.contains(&fd) {
            // SAFETY: nothing in this process owns it: it has made no
            // descriptor yet but the listing's, closed by now.
            unsafe { libc::close(fd) };
        }
    }
    Ok(())
}

/// Takes the descriptors `args` name, which the parent gave: the socket of
/// its orders, the one for connections and the listening one.
pub fn take(args: &[String]) -> Option<[OwnedFd; 3]> {
    let given: Vec<RawFd> = args.iter().filter_map(|a| a.parse().ok()).collect();
    let given: [RawFd; 3] = given.try_into().ok()?;
    keep_only(&given).ok()?;
    // SAFETY: the parent gave these three to this process, which closes
    // them nowhere else.
    Some(given.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// Serves until the parent ends or says something wrong; `args` are the
/// descriptors it gave.
pub fn main(args: &[String]) -> ! {
    let Some([orders, asks, listener]) = take(args) else {
        std::process::exit(2);
    };
    let (orders, asks) = (UnixStream::from(orders), UnixStream::from(asks));
    let Ok(voice) = orders.try_clone() else {
        std::process::exit(2);
    };
    let voice = Voice(Arc::new(Mutex::new(voice)));
    let last = voice.clone();
    std::panic::set_hook(Box::new(move |panic| {
        // The thread that panics may be the one that speaks.
        if let Ok(to) = last.0.try_lock() {
            tell(&to, &Say::Failed(clipped(&panic.to_string())));
        }
        std::process::exit(1);
    }));
    if let Err(why) = serve(BufReader::new(orders), asks, listener.into(), &voice) {
        voice.say(&Say::Failed(why));
    }
    std::process::exit(0);
}

fn serve(
    mut orders: BufReader<UnixStream>,
    asks: UnixStream,
    listener: TcpListener,
    voice: &Voice,
) -> Result<(), String> {
    let mut next = || -> Result<Option<Order>, String> {
        let mut line = String::new();
        match orders.read_line(&mut line).map_err(|e| e.to_string())? {
            0 => Ok(None),
            _ => serde_json::from_str(&line)
                .map(Some)
                .map_err(|e| e.to_string()),
        }
    };
    let Some(Order::Start(start)) = next()? else {
        return Ok(());
    };
    let Start {
        config,
        roots,
        dir,
        offline,
        confine_files,
    } = start;
    // Before the first thread, and before it reads a stranger's byte.
    let cache = dir.join("cache");
    crate::confine::confine(confine_files.then_some(cache.as_path()))
        .map_err(|e| format!("it cannot confine itself: {e}"))?;
    super::sweep(&cache.join("sha256"), config.build_time);
    let host = |url: &str| origin(url).ok_or("no origin");
    let broker = Broker {
        hosts: [(INDEX, host(&config.index)?), (FILES, host(&config.files)?)],
        parent: Mutex::new(asks),
    };
    let agent = super::agent(&roots, broker)?;
    let inner = Arc::new(Inner::new(config, dir, offline, agent, voice.clone()));
    super::accept(listener, &inner);
    voice.say(&Say::Ready);
    while let Some(order) = next()? {
        voice.say(&match order {
            Order::Register { token, build } => {
                inner.builds().insert(token, build.live());
                Say::Registered
            }
            Order::End(token) => Say::Ended(inner.end(&token).ok_or("no such build")?),
            Order::Start(_) => return Err("started twice".into()),
        });
    }
    Ok(())
}

/// Gets connections from the parent, which opens them.
#[derive(Debug)]
pub struct Broker {
    hosts: [(u8, String); 2],
    parent: Mutex<UnixStream>,
}

impl Broker {
    /// A connection to the host of `uri`.
    fn open(&self, parent: &mut UnixStream, uri: &Uri) -> io::Result<TcpStream> {
        let host = origin(&uri.to_string());
        let (byte, _) = self
            .hosts
            .iter()
            .find(|(_, h)| Some(h) == host.as_ref())
            .ok_or_else(|| io::Error::other("neither the index nor the file host"))?;
        parent.write_all(&[*byte])?;
        let mut head = [0; 2];
        let (n, mut passed) = crate::scope::transfer::receive(parent, &mut head)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        parent.read_exact(&mut head[n..])?;
        let mut why = vec![0; head[1].into()];
        parent.read_exact(&mut why)?;
        match passed.pop() {
            Some(fd) if head[0] == 1 => Ok(TcpStream::from(fd)),
            _ => Err(io::Error::other(String::from_utf8_lossy(&why).into_owned())),
        }
    }
}

impl Connector<()> for Broker {
    type Out = Stream;

    fn connect(&self, details: &ConnectionDetails, _: Option<()>) -> Result<Option<Stream>, Error> {
        // The parent has a limit of its own, but knows no request's.
        let asked = Instant::now();
        let in_time = || match details.timeout.not_zero() {
            Some(t) if asked.elapsed() >= *t => Err(Error::Timeout(details.timeout.reason)),
            _ => Ok(()),
        };
        let mut parent = self.parent.lock().unwrap_or_else(PoisonError::into_inner);
        in_time()?;
        let stream = self.open(&mut parent, details.uri)?;
        in_time()?;
        let c = details.config;
        let buffers = LazyBuffers::new(c.input_buffer_size(), c.output_buffer_size());
        Ok(Some(Stream { stream, buffers }))
    }
}

/// The connector of `broker`'s sockets, with TLS on them.
pub fn connector(broker: Broker) -> impl Connector {
    broker.chain(RustlsConnector::default())
}

/// Looks nothing up: the parent does.
#[derive(Debug)]
pub struct Nowhere;

impl Resolver for Nowhere {
    fn resolve(
        &self,
        _: &Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        let mut addrs = self.empty();
        addrs.push(SocketAddr::from(([0, 0, 0, 0], 0)));
        Ok(addrs)
    }
}

/// A socket the parent opened, as `ureq` wants it (its own such type is
/// not exported).
#[derive(Debug)]
pub struct Stream {
    stream: TcpStream,
    buffers: LazyBuffers,
}

/// `e` of a read or write that had `timeout`.
fn timed(e: io::Error, timeout: NextTimeout) -> Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::Timeout(timeout.reason),
        _ => e.into(),
    }
}

fn left(timeout: NextTimeout) -> Option<Duration> {
    timeout.not_zero().map(|t| *t)
}

impl Transport for Stream {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.stream.set_write_timeout(left(timeout))?;
        self.stream
            .write_all(&self.buffers.output()[..amount])
            .map_err(|e| timed(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        self.stream.set_read_timeout(left(timeout))?;
        let n = self
            .stream
            .read(self.buffers.input_append_buf())
            .map_err(|e| timed(e, timeout))?;
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    /// Whether it can take another request: nothing came since the last
    /// reply, not even its end.
    fn is_open(&mut self) -> bool {
        let quiet = |s: &TcpStream| {
            s.set_nonblocking(true)?;
            let got = s.peek(&mut [0]);
            s.set_nonblocking(false)?;
            got
        };
        quiet(&self.stream).is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
    }
}
