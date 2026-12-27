//! Snapshots saved to this process and loaded from it.

use super::*;

/// How long the host's end of a snapshot transfer waits for the guest.
pub const TRANSFER_WAIT: Duration = Duration::from_secs(60);

/// How long a connection to the host's end of a transfer may take to send
/// its token.
pub(super) const TOKEN_WAIT: Duration = Duration::from_secs(2);

/// How long the guest may send nothing of a transfer it began.
pub(super) const STALL_WAIT: Duration = Duration::from_secs(60);

/// How much longer than [`STALL_WAIT`] a whole transfer may take for each
/// MiB it brought: what the kernel gives itself (`TRANSFER_STALL_NS`).
pub(super) const MIB_WAIT: Duration = Duration::from_secs(10);

/// The host's end of a snapshot transfer (design D2 of `snapshots-on-disk`):
/// a TCP listener the guest on a VMM reaches through its network card. It
/// takes only a connection from the guest's address that first sends the
/// request's token: another local process can neither read a file being
/// loaded nor pass bytes off as a saved cell.
#[derive(Debug)]
pub struct Transfer {
    pub(super) listener: std::net::TcpListener,
    /// Where the guest's connections come from, as the host sees them.
    pub(super) guest: std::net::IpAddr,
    /// Where the guest reaches it, and the token.
    pub host: rhizo_control::Host,
}

/// A random token, from the host's generator.
pub(super) fn token() -> Result<u64> {
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("no random token: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

impl Transfer {
    /// A listener for the guest on `vmm`, where it reaches the host.
    pub fn new(vmm: Vmm) -> Result<Self> {
        let guest_sees = crate::hostnet::host_address(vmm);
        let bind = match vmm {
            Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
            _ => guest_sees,
        };
        let listener = std::net::TcpListener::bind((bind, 0))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| format!("cannot listen on {bind} for the transfer: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let ip: std::net::Ipv4Addr = guest_sees.parse().map_err(|e| format!("{e}"))?;
        let guest = crate::hostnet::guest_address(vmm)
            .parse()
            .map_err(|e| format!("{e}"))?;
        Ok(Self {
            listener,
            guest,
            host: rhizo_control::Host {
                ip: ip.octets(),
                port,
                token: token()?,
            },
        })
    }

    /// The guest's connection, within [`TRANSFER_WAIT`].
    pub(super) fn accept(&self) -> Result<std::net::TcpStream> {
        let deadline = Instant::now() + TRANSFER_WAIT;
        loop {
            if let Some(stream) = self.admit()? {
                return Ok(stream);
            }
            if Instant::now() > deadline {
                return Err("the guest did not connect for the transfer".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The next connection waiting, if it is the guest's: from its address
    /// and with the token first; any other is closed unanswered.
    pub fn admit(&self) -> Result<Option<std::net::TcpStream>> {
        match self.listener.accept() {
            Ok((mut stream, peer)) => {
                let mut got = [0u8; 8];
                let admitted = peer.ip() == self.guest
                    && stream.set_nonblocking(false).is_ok()
                    && stream.set_read_timeout(Some(TOKEN_WAIT)).is_ok()
                    && stream.read_exact(&mut got).is_ok()
                    && u64::from_le_bytes(got) == self.host.token
                    && stream.set_read_timeout(None).is_ok();
                Ok(admitted.then_some(stream))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(format!("transfer: {e}")),
        }
    }

    /// Receives, in a thread, everything the guest sends until it closes: an
    /// error past `most` bytes, once it sends nothing for [`STALL_WAIT`],
    /// or once it is that much behind a MiB in [`MIB_WAIT`].
    pub fn receive(self, most: u64) -> thread::JoinHandle<Result<Vec<u8>>> {
        thread::spawn(move || receive(&self.accept()?, most, STALL_WAIT))
    }

    /// Sends `bytes` to the guest, in a thread.
    pub fn send(self, bytes: Vec<u8>) -> thread::JoinHandle<Result> {
        thread::spawn(move || {
            let mut stream = self.accept()?;
            stream
                .write_all(&bytes)
                .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
                .map_err(|e| format!("transfer: {e}"))
        })
    }
}

/// What `stream` sends until it closes, as [`Transfer::receive`] takes it.
pub(super) fn receive(
    mut stream: &std::net::TcpStream,
    most: u64,
    stall: Duration,
) -> Result<Vec<u8>> {
    let started = Instant::now();
    let (mut bytes, mut buf) = (Vec::new(), vec![0; 1 << 16]);
    loop {
        let due = stall + MIB_WAIT * (bytes.len() >> 20) as u32;
        let left = due.saturating_sub(started.elapsed()).min(stall);
        if left.is_zero() {
            return Err("transfer: the guest sends too slowly".into());
        }
        let read = stream
            .set_read_timeout(Some(left))
            .and_then(|()| stream.read(&mut buf));
        match read {
            Ok(0) => return Ok(bytes),
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("transfer: {e}")),
        }
        if bytes.len() as u64 > most {
            return Err(format!("transfer: the guest sends more than {most} bytes"));
        }
    }
}

/// The listener, which has a connection once it is readable.
impl std::os::fd::AsRawFd for Transfer {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.listener.as_raw_fd()
    }
}

/// The snapshot of suspended cell or template `cell`, and the round trip
/// that brought it.
pub(super) fn save(vm: &mut Vm, vmm: Vmm, cell: u32) -> Result<(Vec<u8>, Duration)> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let received = transfer.receive(u64::from(vmm::DEFAULT_MEMORY_MIB) << 20);
    let t0 = Instant::now();
    done(
        vm,
        &Request::Save {
            cell,
            host,
            track: false,
            since: None,
        },
    )?;
    let took = t0.elapsed();
    let bytes = received.join().map_err(|_| "the transfer panicked")??;
    Ok((bytes, took))
}

/// Loads `bytes` as a suspended cell or a template; the cell, and the round
/// trip.
pub(super) fn load(
    vm: &mut Vm,
    vmm: Vmm,
    bytes: Vec<u8>,
    template: bool,
) -> Result<(u32, Duration)> {
    let transfer = Transfer::new(vmm)?;
    let (host, size) = (transfer.host, bytes.len() as u64);
    let sent = transfer.send(bytes);
    let (Body::Cell(cell), took) = done(
        vm,
        &Request::Load {
            size,
            template,
            host,
            placement: Placement::root(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        },
    )?
    else {
        return Err("`load` returned no cell".into());
    };
    sent.join().map_err(|_| "the transfer panicked")??;
    Ok((cell, took))
}

/// Snapshot files (spec `benchmarks`, design D6 of `snapshots-on-disk`):
/// the chat agent frozen into a template after one turn, saved, and loaded
/// into a freshly booted VM, where a cell of it answers; then a cold start
/// on that VM.
pub(super) fn snapshot_files(
    mut vm: Vm,
    vmm: Vmm,
    kernel: &Path,
    opts: RunOptions,
) -> Result<Vec<(&'static str, &'static str, f64)>> {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let url = fake_model(vmm)?;
    // The static agent's template, as ready as the CPython one below is
    // before its turn (design D6 of `add-cell-modules`).
    let fixed = static_agent(&mut vm, &url, &mut Vec::new())?;
    done(&mut vm, &Request::Freeze(fixed))?;
    let static_bytes = save(&mut vm, vmm, fixed)?.0.len();
    done(&mut vm, &Request::Kill(fixed))?;
    let agent = chat_agent(&mut vm, &url)?;
    let mut partial = Vec::new();
    while chat_line(&mut vm, agent, &mut partial)? != CHAT_READY {}
    chat_turn(&mut vm, agent, &mut partial, 0)?;
    done(&mut vm, &Request::Freeze(agent))?;
    let (file, saved) = save(&mut vm, vmm, agent)?;
    vm.shutdown();
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let size = file.len();
    let (template, loaded) = load(&mut vm, vmm, file, true)?;
    let t0 = Instant::now();
    let (Body::Cells(cells), _) = done(&mut vm, &Request::fork(template, 1))? else {
        return Err("`fork` returned no cells".into());
    };
    done(&mut vm, &Request::Output(cells[0]))?;
    let mut partial = Vec::new();
    chat_turn(&mut vm, cells[0], &mut partial, 1)?;
    let loaded_answer = t0.elapsed();
    let t0 = Instant::now();
    let cold = chat_agent(&mut vm, &url)?;
    let mut partial = Vec::new();
    while chat_line(&mut vm, cold, &mut partial)? != CHAT_READY {}
    chat_turn(&mut vm, cold, &mut partial, 0)?;
    let cold_answer = t0.elapsed();
    vm.shutdown();
    Ok(vec![
        ("snapshot.save_us", "us", us(saved)),
        ("snapshot.load_us", "us", us(loaded)),
        ("snapshot.file_bytes", "bytes", size as f64),
        ("snapshot.loaded_answer_us", "us", us(loaded_answer)),
        ("snapshot.cold_answer_us", "us", us(cold_answer)),
        ("chat.static_bytes", "bytes", static_bytes as f64),
    ])
}
