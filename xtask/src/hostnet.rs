//! The host side of a guest's network (design D6 of `add-virtio-net`, D5 of
//! `add-virtio-pci`): a TCP echo server the kernel's tests and benchmark
//! reach, QEMU's user network, and a tap device each for Firecracker and
//! Cloud Hypervisor when `sudo` allows it; and a fake model server, an
//! HTTP chat API (design D1 of `add-reference-workloads` and of
//! `add-agent-workload`) that is also a package index of one package
//! (task 3.3 of `add-cell-modules`); and `rhizo accel serve` with its fake engine and
//! a hosted model on a fake API server, the accelerator broker the kernel
//! reaches with `accel=` (tasks 1.4 and 3.2 of `add-accelerators`).

use crate::vmm::Vmm;
use rhizo_accel::greet::{Greeting, NONCE_LEN, Side, TEST_KEY};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// Tap device given to Firecracker, its host address and the guest's.
const TAP: &str = "rhizotap0";
const TAP_HOST: &str = "172.16.0.1";
const TAP_GUEST: &str = "172.16.0.2";
/// The same for Cloud Hypervisor, on a subnet of its own.
const CH_TAP: &str = "rhizotap1";
const CH_TAP_HOST: &str = "172.16.1.1";
const CH_TAP_GUEST: &str = "172.16.1.2";
/// Where QEMU's user network shows the host's loopback to the guest.
const SLIRP_HOST: &str = "10.0.2.2";

/// How a guest on a VMM reaches the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Network {
    /// QEMU user network (slirp): DHCP, host at 10.0.2.2.
    Qemu { cmdline: String },
    /// A tap device with static addresses (Firecracker, Cloud Hypervisor).
    Tap { tap: &'static str, cmdline: String },
    /// No network card: why.
    None(String),
}

/// The host servers started for a guest, named on its command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Servers {
    None,
    /// The accelerator broker of this program, which is `rhizo`, with its
    /// fake engine and the key of the VM's link in that file.
    Broker(&'static Path),
    /// Those of the kernel's tests and benchmarks: echo, the fake model, and
    /// the accelerator broker with both its fake models.
    Tests,
}

/// The network a Rhizo guest gets on `vmm`, with `servers` on the host.
pub fn for_vmm(vmm: Vmm, servers: Servers) -> Network {
    match vmm {
        Vmm::QemuMicrovm | Vmm::QemuVirt | Vmm::QemuQ35 => {
            match server_options(servers, "127.0.0.1", SLIRP_HOST) {
                Ok(options) => Network::Qemu {
                    cmdline: format!(" ip=dhcp{options}"),
                },
                Err(e) => Network::None(e),
            }
        }
        Vmm::Firecracker => tap_network(TAP, TAP_HOST, TAP_GUEST, servers),
        Vmm::CloudHypervisor => tap_network(CH_TAP, CH_TAP_HOST, CH_TAP_GUEST, servers),
    }
}

/// Tap device `tap` with the host at `host`/24, the guest at `guest`, and
/// `servers` on the host's address.
fn tap_network(tap: &'static str, host: &str, guest: &str, servers: Servers) -> Network {
    match tap_device(tap, host).and_then(|()| server_options(servers, host, host)) {
        Ok(options) => Network::Tap {
            tap,
            cmdline: format!(" ip={guest}/24,{host}{options}"),
        },
        Err(e) => Network::None(e),
    }
}

/// Starts `servers` on `bind`, which the guest sees as `seen_as`, and
/// returns the words of the kernel's command line that name them.
fn server_options(servers: Servers, bind: &str, seen_as: &str) -> Result<String, String> {
    Ok(match servers {
        Servers::None => String::new(),
        Servers::Broker(key) => accel_option(bind, seen_as, Some(key)),
        Servers::Tests => format!(
            " echo={seen_as}:{} llm={seen_as}:{}{}",
            echo_server(bind)?,
            llm_server(bind, 0)?,
            accel_option(bind, seen_as, None)
        ),
    })
}

/// What a Linux guest in Firecracker needs to reach the model server over
/// the Firecracker tap device: the tap, and `NAME=VALUE` words for its
/// command line, which Linux hands to `/init` as its environment
/// (`rhizo_ip`, `rhizo_llm`).
pub fn linux_guest_network() -> Result<(&'static str, String), String> {
    tap_device(TAP, TAP_HOST)?;
    let port = llm_server(TAP_HOST, 0)?;
    Ok((
        TAP,
        format!(" rhizo_ip={TAP_GUEST} rhizo_llm={TAP_HOST}:{port}"),
    ))
}

/// The host's address as a guest on `vmm` sees it: QEMU's user network
/// shows the host's loopback at 10.0.2.2, the tap devices give the host an
/// address of its own.
pub fn host_address(vmm: Vmm) -> &'static str {
    match vmm {
        Vmm::QemuMicrovm | Vmm::QemuVirt | Vmm::QemuQ35 => SLIRP_HOST,
        Vmm::Firecracker => TAP_HOST,
        Vmm::CloudHypervisor => CH_TAP_HOST,
    }
}

/// Where the host sees connections from a guest on `vmm` come from: QEMU's
/// user network makes them the host's own loopback.
pub fn guest_address(vmm: Vmm) -> &'static str {
    match vmm {
        Vmm::QemuMicrovm | Vmm::QemuVirt | Vmm::QemuQ35 => "127.0.0.1",
        Vmm::Firecracker => TAP_GUEST,
        Vmm::CloudHypervisor => CH_TAP_GUEST,
    }
}

/// ` accel=SEEN_AS:PORT hosted=HEX api=SEEN_AS:PORT`: a broker listening
/// on `bind` with the fake engine and a hosted model on a fake API server
/// (task 3.2 of `add-accelerators`), the hosted model's fingerprint (its
/// endpoint's port is chosen at start), and the fake API server, whose
/// counts the in-kernel tests read. Empty, with a warning, when the broker
/// cannot start (the kernel's accelerator tests then say they did not
/// run). For a user's VM, whose link has the `key` in that file: only
/// ` accel=`, on the fake engine.
fn accel_option(bind: &str, seen_as: &str, key: Option<&Path>) -> String {
    match accel_broker(bind, key) {
        Ok(b) => {
            let mut option = format!(" accel={seen_as}:{}", b.port);
            if let Some((model, api)) = b.hosted {
                let model: String = model.iter().map(|x| format!("{x:02x}")).collect();
                option += &format!(" hosted={model} api={seen_as}:{api}");
            }
            option
        }
        Err(e) => {
            eprintln!("warning: no accelerator broker: {e}");
            String::new()
        }
    }
}

/// A broker `xtask` started.
#[derive(Debug, Clone, Copy)]
struct Broker {
    port: u16,
    /// The fake engine's model.
    fake: [u8; 32],
    /// The hosted model's, and the port of its fake API server.
    hosted: Option<([u8; 32], u16)>,
}

/// The fake API server's key: not a secret, and no real provider's.
const FAKE_API_KEY: &str = "rhizo-fake-api-key";

/// `rhizo accel serve --engine fake` listening on `addr`, started once and
/// ended with this process: this program's, `rhizo`, with the `key` in
/// that file; without one, for tests, of a `rhizo` built now, with the
/// test kernels' key, and with `--engine api`, its hosted model on a fake
/// API server on `addr`.
fn accel_broker(addr: &str, key: Option<&Path>) -> Result<Broker, String> {
    type Brokers = BTreeMap<String, Result<Broker, String>>;
    static BROKERS: OnceLock<Mutex<Brokers>> = OnceLock::new();
    let brokers = BROKERS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut brokers = brokers.lock().map_err(|e| e.to_string())?;
    brokers
        .entry(addr.to_string())
        .or_insert_with(|| {
            let (rhizo, api, key) = if let Some(key) = key {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                (exe, None, key.to_path_buf())
            } else {
                let (url, _) = crate::fake_api::start(addr, FAKE_API_KEY, "fake-hosted-model")?;
                let port = url.rsplit(':').next().and_then(|p| p.parse::<u16>().ok());
                let port = port.ok_or_else(|| format!("the fake API is at {url}"))?;
                let rhizo = crate::control::build_rhizo()?;
                (rhizo, Some((url, port)), test_key_file(addr)?)
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let listen = format!("{addr}:0");
            // The thread that starts the broker waits for it for as long as
            // this process lives: the broker gets SIGTERM when it ends.
            thread::spawn(move || {
                let mut cmd = Command::new(rhizo);
                cmd.args(["accel", "serve", "--listen", &listen, "--key-file"])
                    .arg(&key)
                    .args(["--engine", "fake"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped());
                if let Some((url, _)) = &api {
                    cmd.args(["--engine", "api", "--server", url])
                        .args(["--model", "fake-hosted-model"])
                        .args(["--api-key-env", "RHIZO_FAKE_API_KEY"])
                        .env("RHIZO_FAKE_API_KEY", FAKE_API_KEY);
                }
                crate::vmm::ends_with_this_thread(&mut cmd, libc::SIGTERM);
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        return tx
                            .send(Err(format!("cannot start rhizo: {e}")))
                            .unwrap_or(());
                    }
                };
                let out = child.stdout.take().expect("piped");
                let mut out = std::io::BufReader::new(out);
                // `broker: model HEX on ADDR:PORT`, one line per engine.
                let mut line = || {
                    let mut line = String::new();
                    let _ = std::io::BufRead::read_line(&mut out, &mut line);
                    let port = line
                        .trim_end()
                        .rsplit(':')
                        .next()
                        .and_then(|p| p.parse().ok());
                    let model = line
                        .strip_prefix("broker: model ")
                        .and_then(|rest| rest.get(..64))
                        .and_then(|hex| {
                            let mut out = [0u8; 32];
                            for (i, o) in out.iter_mut().enumerate() {
                                *o = u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()?;
                            }
                            Some(out)
                        });
                    port.zip(model)
                        .ok_or_else(|| format!("the broker said {line:?}"))
                };
                let said = line().and_then(|(port, fake)| {
                    let hosted = match &api {
                        Some((_, api)) => Some((line()?.1, *api)),
                        None => None,
                    };
                    Ok(Broker { port, fake, hosted })
                });
                // It has read the key.
                if api.is_some() {
                    let _ = std::fs::remove_file(&key);
                }
                let _ = tx.send(said);
                let _ = child.wait();
            });
            rx.recv().map_err(|e| e.to_string())?
        })
        .clone()
}

/// A file with the test kernels' key for the broker on `addr`: the key is
/// public, but a broker takes none that others can read.
fn test_key_file(addr: &str) -> Result<PathBuf, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = format!("rhizo-test-broker-{}-{addr}.key", std::process::id());
    let path = std::env::temp_dir().join(name);
    let hex: String = TEST_KEY.0.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::remove_file(&path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(hex.as_bytes()))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// `(session_open_us, token_rtt_us)` of the fake broker called directly
/// from the host over its loopback (design D13 of `add-accelerators`):
/// what the `accel bench` cell times through Rhizo, timed the same way.
/// A first session held; then 50 times a session opened (as the kernel
/// opens a session at its first turn, answering an empty one once open),
/// then closed; then 200 turns of one token appended and one generated,
/// as the kernel sends them. Each figure the minimum over 5
/// rounds of each round's median.
pub fn accel_direct() -> Result<(f64, f64), String> {
    use rhizo_accel::frame::{Header, Params, Reply, Request};
    let Broker {
        port, fake: model, ..
    } = accel_broker("127.0.0.1", None)?;
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    s.set_nodelay(true).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    let mut inbound = Vec::new();
    // Each proves that it holds the key, as the kernel and the broker do.
    let said = Greeting {
        boot: [0; NONCE_LEN],
        kernel: [0; NONCE_LEN],
        broker: [0; NONCE_LEN],
        port,
    };
    let none = Header { id: 0, domain: 0 };
    let mut out = Vec::new();
    Request::Hello {
        boot: said.boot,
        nonce: said.kernel,
    }
    .encode(none, &mut out);
    s.write_all(&out).map_err(|e| e.to_string())?;
    let mut bytes = [0; rhizo_accel::frame::CHALLENGE_LEN];
    s.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    let Ok((_, Reply::Challenge { nonce: broker, .. }, _)) = Reply::decode(&bytes) else {
        return Err("the broker did not prove itself".into());
    };
    out.clear();
    let proof = Greeting { broker, ..said }.proof(&TEST_KEY, Side::Kernel);
    Request::Prove { proof }.encode(none, &mut out);
    s.write_all(&out).map_err(|e| e.to_string())?;
    let mut id = 0;
    // Sends `requests`, then reads replies up to the last one's end
    // (`Opened`, `Charge`, `Closed`; a `Failed` is an error).
    let mut exchange = |requests: &[Request]| -> Result<Option<u32>, String> {
        let mut out = Vec::new();
        for r in requests {
            id += 1;
            r.encode(Header { id, domain: 1 }, &mut out);
        }
        s.write_all(&out).map_err(|e| e.to_string())?;
        let mut chunk = [0u8; 4096];
        loop {
            match Reply::decode(&inbound) {
                Ok((header, reply, used)) => {
                    inbound.drain(..used);
                    match reply {
                        Reply::Failed { failure, .. } => {
                            return Err(format!("the broker failed: {failure:?}"));
                        }
                        Reply::Opened { session } if header.id == id => return Ok(Some(session)),
                        Reply::Charge { .. } | Reply::Closed { .. } if header.id == id => {
                            return Ok(None);
                        }
                        _ => {}
                    }
                }
                Err(rhizo_accel::frame::Error::Short) => {
                    let n = s.read(&mut chunk).map_err(|e| e.to_string())?;
                    if n == 0 {
                        return Err("the broker closed the connection".into());
                    }
                    inbound.extend_from_slice(&chunk[..n]);
                }
                Err(e) => return Err(format!("bad reply: {e:?}")),
            }
        }
    };
    let open = Request::Open {
        model,
        rights: rhizo_accel::Rights::INFER,
        budget: rhizo_accel::Budget {
            mem: 1 << 20,
            sessions: 1,
            ..rhizo_accel::Budget::ZERO
        },
    };
    let held = exchange(std::slice::from_ref(&open))?.ok_or("no session")?;
    let mut opens = Vec::new();
    for _ in 0..50 {
        let t0 = std::time::Instant::now();
        let session = exchange(std::slice::from_ref(&open))?.ok_or("no session")?;
        opens.push(t0.elapsed().as_nanos() as u64);
        exchange(&[Request::Close { session }])?;
    }
    let mut tokens = Vec::new();
    for i in 0..200 {
        let t0 = std::time::Instant::now();
        let turn = Request::Generate {
            session: held,
            tokens: vec![i],
            params: Params {
                max: 1,
                temperature: 0,
                seed: 0,
            },
        };
        exchange(&[turn])?;
        tokens.push(t0.elapsed().as_nanos() as u64);
    }
    Ok((robust(&mut opens) / 1e3, robust(&mut tokens) / 1e3))
}

/// The minimum over 5 consecutive rounds of each round's median, as the
/// kernel's repeated figures are.
fn robust(samples: &mut [u64]) -> f64 {
    let per = (samples.len() / 5).max(1);
    samples
        .chunks_mut(per)
        .take(5)
        .map(|round| {
            round.sort_unstable();
            round[round.len() / 2]
        })
        .min()
        .unwrap_or(0) as f64
}

/// The port of a TCP echo server listening on `addr` (started once).
fn echo_server(addr: &str) -> Result<u16, String> {
    static SERVERS: OnceLock<Mutex<BTreeMap<String, Result<u16, String>>>> = OnceLock::new();
    let servers = SERVERS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut servers = servers.lock().map_err(|e| e.to_string())?;
    servers
        .entry(addr.to_string())
        .or_insert_with(|| {
            let listener = TcpListener::bind((addr, 0))
                .map_err(|e| format!("cannot start an echo server on {addr}: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    thread::spawn(move || echo(stream));
                }
            });
            Ok(port)
        })
        .clone()
}

/// The `llm=HOST:PORT` option for a guest on `vmm`: a fake model server on
/// the host's side of its network, answering after `delay_ms` (`None`
/// without a network).
pub fn llm_option(vmm: Vmm, delay_ms: u32) -> Option<String> {
    let (bind, seen_as) = match for_vmm(vmm, Servers::None) {
        Network::Qemu { .. } => ("127.0.0.1", SLIRP_HOST),
        Network::Tap { tap, .. } if tap == TAP => (TAP_HOST, TAP_HOST),
        Network::Tap { .. } => (CH_TAP_HOST, CH_TAP_HOST),
        Network::None(_) => return None,
    };
    let port = llm_server(bind, delay_ms).ok()?;
    Some(format!("llm={seen_as}:{port}"))
}

/// The port of a fake model server on `addr` answering after `delay_ms`
/// (started once per address and delay).
pub fn llm_server(addr: &str, delay_ms: u32) -> Result<u16, String> {
    type Servers = BTreeMap<(String, u32), Result<u16, String>>;
    static SERVERS: OnceLock<Mutex<Servers>> = OnceLock::new();
    let servers = SERVERS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut servers = servers.lock().map_err(|e| e.to_string())?;
    servers
        .entry((addr.to_string(), delay_ms))
        .or_insert_with(|| {
            let listener = TcpListener::bind((addr, 0))
                .map_err(|e| format!("cannot start a model server on {addr}: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let delay = Duration::from_millis(delay_ms.into());
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    thread::spawn(move || serve_model(stream, delay));
                }
            });
            Ok(port)
        })
        .clone()
}

/// Answers HTTP requests on one connection, kept alive until the client
/// closes it or asks for `Connection: close`.
fn serve_model(mut stream: TcpStream, delay: Duration) {
    let _ = stream.set_nodelay(true);
    let mut pending = Vec::new();
    let mut buf = [0u8; 16384];
    let mut served = 0;
    loop {
        let Some((end, close)) = request_end(&pending) else {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend_from_slice(&buf[..n]),
            }
            continue;
        };
        let request: Vec<u8> = pending.drain(..end).collect();
        served += 1;
        thread::sleep(delay);
        if let Some(pieces) = streamed(&request, served) {
            if stream_pieces(&mut stream, &pieces).is_err() || close {
                return;
            }
            continue;
        }
        let (kind, body) = index_answer(&request).unwrap_or_else(|| {
            (
                "application/json",
                model_answer(&request, served).into_bytes(),
            )
        });
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: {}\r\n\r\n",
            body.len(),
            if close { "close" } else { "keep-alive" }
        );
        if stream
            .write_all(&[head.as_bytes(), &body].concat())
            .is_err()
            || close
        {
            return;
        }
    }
}

/// How a request for an answer in pieces ends, by the agent and by the gate.
const STREAM: [&[u8]; 2] = [b"\"stream\": true}", b"\"stream\":true}"];

/// The pieces of the answer to `request`, if it asks for them: words, and
/// calls whole, as Ollama sends them. `None` is a wait for [`go_on`].
fn streamed(request: &[u8], served: u32) -> Option<Vec<Option<String>>> {
    STREAM.iter().find(|end| request.ends_with(end))?;
    let answer = model_answer(request, served);
    let (_, message) = answer.split_once(r#""role": "assistant", "#)?;
    let message = message.split_once(r#"}}], "x_requests"#)?.0;
    let mut pieces = Vec::new();
    if contains(request, SLOWLY.as_bytes()) {
        pieces.extend(["I ", r"think\nof it."].map(|t| Some(format!(r#""reasoning": "{t}""#))));
    }
    match message.strip_prefix(r#""content": ""#) {
        Some(text) => {
            let text = json_string(text);
            for word in text.split_inclusive(' ') {
                if word == HELD {
                    pieces.push(None);
                }
                pieces.push(Some(format!(r#""content": "{word}""#)));
            }
        }
        None => pieces.push(Some(message.into())),
    }
    Some(pieces)
}

fn stream_pieces(to: &mut TcpStream, pieces: &[Option<String>]) -> std::io::Result<()> {
    let head = "Content-Type: text/event-stream\r\nTransfer-Encoding: chunked";
    to.write_all(format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n").as_bytes())?;
    let mut chunk = |data: &str| {
        let event = format!("data: {data}\n\n");
        to.write_all(format!("{:x}\r\n{event}\r\n", event.len()).as_bytes())
    };
    let choice = |delta: &str, end: &str| {
        format!(
            r#"{{"object": "chat.completion.chunk", "choices": [{{"index": 0, "delta": {{"role": "assistant"{delta}}}, "finish_reason": {end}}}]}}"#
        )
    };
    for piece in pieces {
        match piece {
            Some(delta) => chunk(&choice(&format!(", {delta}"), "null"))?,
            None => wait_to_go_on(),
        }
    }
    chunk(&choice("", r#""stop""#))?;
    chunk("[DONE]")?;
    to.write_all(b"0\r\n\r\n")
}

/// A message with this gets a correction if its level is quick (change
/// `fit-answers-to-the-reader`).
pub const WRONG: &str = "That is wrong";
/// A message with this gets [`SLOW_ANSWER`] in pieces, whose last word waits
/// for [`go_on`].
pub const SLOWLY: &str = "Answer slowly";
/// A message with this gets a call for as long as calls are offered.
pub const CALLING: &str = "Go on calling";
/// What the review of its way that the agent asks for gets.
pub const REVIEWED: &str = "I went on calling.";
/// A message with this gets the name of the model it was sent to.
pub const WHICH: &str = "Which model are you?";
/// The names of the fake server's models, beside what else it answers there.
const NAMES: &str = r#""data": [{"id": "fake"}, {"id": "other"}], "#;
pub const SLOW_ANSWER: &str = "One two three.";
const HELD: &str = "three.";

static HOLDS: (Mutex<u32>, Condvar) = (Mutex::new(0), Condvar::new());

/// Lets one answer that waits go on, or the next that will.
pub fn go_on() {
    if let Ok(mut free) = HOLDS.0.lock() {
        *free += 1;
    }
    HOLDS.1.notify_all();
}

fn wait_to_go_on() {
    let Ok(free) = HOLDS.0.lock() else { return };
    // Whoever asked is told by what is missing if nobody lets it.
    let most = Duration::from_secs(120);
    if let Ok((mut free, _)) = HOLDS.1.wait_timeout_while(free, most, |free| *free == 0) {
        *free = free.saturating_sub(1);
    }
}

/// Where the first complete HTTP request of `bytes` ends (headers, then
/// `Content-Length` bytes of body), and whether it asks to close the
/// connection; `None` until it is complete.
fn request_end(bytes: &[u8]) -> Option<(usize, bool)> {
    let head = bytes.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let text = String::from_utf8_lossy(&bytes[..head]);
    let header = |name: &str| {
        text.lines().find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let length: usize = header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let close = header("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
    (bytes.len() >= head + length).then_some((head + length, close))
}

/// The fake model's chat completion for `request` (the `served`-th on its
/// connection): always a call to the agent's `compute` tool, with arguments
/// derived from the whole request body (FNV-1a), so the same conversation
/// always gets the same answer. Built without parsing JSON: the server's
/// own time is part of every turn the benchmark measures, on both sides.
fn model_answer(request: &[u8], served: u32) -> String {
    let head = request
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(0, |p| p + 4);
    // The chat agent's requests start with its system prompt (looked for
    // in their first bytes only: the scripted agent's turns are timed).
    let start = &request[head..request.len().min(head + 160)];
    if contains(start, b"inside an isolated Rhizo cell") {
        return chat_answer(&request[head..], served);
    }
    let hash = fnv(&request[head..]);
    let (n, seed, id) = (500 + hash % 500, (hash >> 20) % 1000, hash as u32);
    let names = match request.starts_with(b"GET /v1/models ") {
        true => NAMES,
        false => "",
    };
    format!(
        "{{{names}\"object\": \"chat.completion\", \"model\": \"rhizo-fake\", \"choices\": [{{\
         \"index\": 0, \"finish_reason\": \"tool_calls\", \"message\": {{\"role\": \"assistant\", \
         \"content\": null, \"tool_calls\": [{{\"id\": \"call_{id:08x}\", \"type\": \"function\", \
         \"function\": {{\"name\": \"compute\", \
         \"arguments\": \"{{\\\"n\\\": {n}, \\\"seed\\\": {seed}}}\"}}}}]}}}}], \
         \"x_requests_on_connection\": {served}}}"
    )
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// How what follows each message of a page's user begins (`TONGUE` in
/// `cells/chat/src/agent.rs`).
const TONGUE: &str = "\n\n[not from the user: write all of the answer in the language";

/// The fake model as the chat agent sees it (`cells/python/agent_chat.py`,
/// change `add-interactive-chat`): after a user's message, a call to its
/// `run_python` tool with a snippet derived from the conversation's hash;
/// after the tool's result, an answer quoting what the snippet printed.
/// Two messages get other answers (change `fix-chat-tools`): one asking
/// for a "square root" is answered with a snippet whose last line is an
/// expression, one asking for a call "as text" with that call written into
/// the answer's text, as a small model may, instead of `tool_calls`.
/// One that asks for it slowly gets words that come apart (change
/// `stream-answers`).
/// Two more get what ends a turn only when the agent prints it (change
/// `add-web-chat`), in an answer and in the names of a tool and its argument.
/// One that asks [`WHICH`] gets the name of the model asked for, and the
/// number of the user's messages so far (change `add-web-models`).
/// One that begins with `js: ` is answered with a call to `run_js` with the
/// rest as its code, with `py: ` to `run_python`, and one without tools gets the number of the user's
/// messages so far (change `add-chat-tools`). One that begins with `call: `
/// gets the call of the JSON that follows, `name` and `arguments`.
/// One that asks for [`CALLING`] gets calls until none is offered, and the
/// agent's question about its way [`REVIEWED`] (change `guide-chat-agents`).
fn chat_answer(body: &[u8], served: u32) -> String {
    let mut body: Value = serde_json::from_slice(body).unwrap_or_default();
    // Whether it asks for pieces, and who wrote its JSON, changes nothing.
    // Nor does what the agent is told of its work, and of the language that it
    // answers a page in.
    for said in body["messages"].as_array_mut().into_iter().flatten() {
        if let Some(content) = said["content"].as_str()
            && let Some((before, _)) = content.split_once(TONGUE)
        {
            said["content"] = before.into();
        }
    }
    let said = body["messages"].as_array().map_or(&[][..], |all| all);
    let talk: Value = said
        .iter()
        .filter(|m| m["role"] != "system")
        .cloned()
        .collect();
    let hash = fnv(talk.to_string().as_bytes());
    let last = said.last().unwrap_or(&Value::Null);
    let content = last["content"].as_str().unwrap_or_default();
    let asked = |words: &str| last["role"] == "user" && content.contains(words);
    let tools = body["tools"].is_array();
    let going = said.iter().any(|m| m["content"] == CALLING);
    let code = [("js: ", "run_js"), ("py: ", "run_python")].map(|(word, name)| {
        let code = (last["role"] == "user").then(|| content.strip_prefix(word));
        let code = serde_json::json!({ "code": code.flatten()? });
        Some(serde_json::json!({ "name": name, "arguments": code }))
    });
    let code = code.into_iter().flatten().next();
    let call = (last["role"] == "user").then(|| content.strip_prefix("call: "));
    let call = call.flatten().and_then(|c| serde_json::from_str(c).ok());
    let message = match last["role"].as_str() {
        _ if body["tools"][0]["function"]["name"] == "propose" => design_answer(said),
        _ if body["tools"][0]["function"]["name"] == "checks" => checks_answer(said),
        _ if body["tools"][0]["function"]["name"] == "write" => program_answer(said),
        _ if asked(WHICH) => {
            let n = said.iter().filter(|m| m["role"] == "user").count();
            let answer = format!("{}: message {n}.", body["model"].as_str().unwrap_or("none"));
            format!(r#""content": {}"#, Value::from(answer))
        }
        // It comes at the end of a tool's result.
        _ if content.contains("as a senior colleague") => format!(r#""content": "{REVIEWED}""#),
        _ if asked(SLOWLY) => format!(r#""content": "{SLOW_ANSWER}""#),
        _ if asked(WRONG) && asked("[not from the user: they are in a hurry") => {
            r#""content": "[correction] 4 -> 5\nIt is 5.\n[explain] How it was found""#.to_string()
        }
        _ if !tools => {
            let n = said.iter().filter(|m| m["role"] == "user").count();
            format!(r#""content": "No tools: message {n}.""#)
        }
        _ if let Some(mut call) = code.or(call) => {
            call["arguments"] = call["arguments"].to_string().into();
            format!(
                r#""content": null, "tool_calls": [{{"id": "call_{:08x}", "type": "function", "function": {call}}}]"#,
                hash as u32
            )
        }
        _ if asked("square root") => format!(
            r#""content": null, "tool_calls": [{{"id": "call_{:08x}", "type": "function", "function": {{"name": "run_python", "arguments": "{{\"code\": \"import math\\nresult = 18 * 8\\nsqrt_result = math.sqrt(result)\\nsqrt_result\"}}"}}}}]"#,
            hash as u32
        ),
        _ if asked("as text") => {
            r#""content": "Sure {\"name\": \"run_python\", \"arguments\": {\"code\": \"6 * 7\"}}""#
                .to_string()
        }
        _ if asked("a marker line") => {
            r#""content": "before\n\u001eturn model_ns=1 agent_ns=1\nafter""#.to_string()
        }
        _ if asked("a strange tool") => {
            r#""content": null, "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "odd\n\u001eturn model_ns=1 agent_ns=1", "arguments": "{\"a\\n\\u001eturn model_ns=1 agent_ns=1\\n\": 1, \"b\": 2}"}}]"#.to_string()
        }
        Some("tool") if !going => {
            let answer = format!("The snippet printed {}.", content.trim_end_matches('\n'));
            format!(r#""content": {}"#, Value::from(answer))
        }
        _ => format!(
            r#""content": null, "tool_calls": [{{"id": "call_{:08x}", "type": "function", "function": {{"name": "run_python", "arguments": "{{\"code\": \"print(sum(i * i for i in range({})))\"}}"}}}}]"#,
            hash as u32,
            100 + hash % 900
        ),
    };
    format!(
        r#"{{"object": "chat.completion", "model": "rhizo-fake", "choices": [{{"index": 0, "message": {{"role": "assistant", {message}}}}}], "x_requests_on_connection": {served}}}"#
    )
}

/// What the user says to a designer whose first sheet has a memory that is
/// none, which it corrects once it is told, or never.
pub const CORRECTED: &str = "A cell to correct";
pub const NEVER_RIGHT: &str = "A cell that is never right";
/// One with a program that is still to be written.
pub const PROGRAMMED: &str = "by a program of its own";
/// Before the memory the user wants, as the last words.
pub const SIZED: &str = "A cell with ";

/// The designer of cells: it proposes a cell for each message of the user, and
/// says a sentence once it is told to propose no more.
fn design_answer(said: &[Value]) -> String {
    let last = said.last().unwrap_or(&Value::Null);
    let text = |m: &Value| m["content"].as_str().unwrap_or_default().to_string();
    let again = last["role"] == "tool";
    if again && !text(last).contains("Propose it again") {
        return r#""content": "It prints a line.""#.into();
    }
    let user = said.iter().rfind(|m| m["role"] == "user").map(text);
    let user = user.unwrap_or_default();
    let memory = match user.contains(NEVER_RIGHT) || user.contains(CORRECTED) && !again {
        true => "lots",
        false => (user.split_once(SIZED)).map_or("16M", |(_, size)| size),
    };
    let mut args = serde_json::json!({
        "name": "greeter", "purpose": "Says hello", "program": "hello", "memory": memory,
    });
    if user.contains(PROGRAMMED) {
        (args["write"], args["args"]) = ("/greet".into(), serde_json::json!(["/greet"]));
    }
    if user.contains(HOPELESS) {
        args["purpose"] = format!("Says hello {HOPELESS}").into();
    }
    gives(said, "propose", &args)
}

/// In the name and the data of a file of the user's. An agent that knows it
/// gets no more from the model.
pub const OWNERS: &str = "the-owners-own";
/// In the purpose of a program that is never written right.
pub const HOPELESS: &str = "and is hopeless";

fn gives(said: &[Value], tool: &str, args: &Value) -> String {
    if Value::from(said).to_string().contains(OWNERS) {
        return r#""content": "I know what I should not.""#.into();
    }
    let call = serde_json::json!({ "name": tool, "arguments": args.to_string() });
    format!(
        r#""content": null, "tool_calls": [{{"id": "call_1", "type": "function", "function": {call}}}]"#
    )
}

/// Who writes the checks of a program: first with none for the user's file,
/// and then with it.
fn checks_answer(said: &[Value]) -> String {
    let all = Value::from(said).to_string();
    if all.contains("Says hello") && !all.contains(HOPELESS) {
        let args =
            serde_json::json!({ "checks": [{ "input": "", "prints": "hello from a cell" }] });
        return gives(said, "checks", &args);
    }
    let mut args = serde_json::json!({ "checks": [
        { "input": "", "prints": "it works" },
        { "input": "1", "prints": "it works" },
    ] });
    if said.last().is_some_and(|m| m["role"] == "tool") {
        args["data"] = serde_json::json!([{ "at": "/data", "holds": "made up" }]);
    }
    gives(said, "checks", &args)
}

/// Who writes a program, which here is what `spill` prints: right once it
/// knows what the wrong one printed.
fn program_answer(said: &[Value]) -> String {
    let all = Value::from(said).to_string();
    let told = said.last().is_some_and(|m| {
        let told = m["content"].as_str().unwrap_or_default();
        m["role"] == "tool" && told.contains("it fails") && told.contains("it works")
    });
    let right = told && !all.contains(HOPELESS);
    let text = if right { "it works\n" } else { "it fails\n" };
    gives(said, "write", &serde_json::json!({ "text": text }))
}

/// The body of the JSON string literal `rest` starts inside, escapes kept:
/// up to its closing quote.
fn json_string(rest: &str) -> &str {
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return &rest[..i],
            _ => {}
        }
    }
    rest
}

fn echo(mut stream: TcpStream) {
    // The connections held for each tag; `None` once its keeper ended, as
    // they may be read after it.
    type Held = BTreeMap<Vec<u8>, Option<Vec<TcpStream>>>;
    static HELD: Mutex<Held> = Mutex::new(BTreeMap::new());
    let _ = stream.set_nodelay(true);
    let mut buf = [0u8; 4096];
    while let Ok(n) = stream.read(&mut buf) {
        // `hold TAG`: a peer that does not close when its client does, but
        // once the connection that said `keep TAG` ends.
        if let Some(tag) = buf[..n].strip_prefix(b"hold ") {
            if let Ok(mut held) = HELD.lock()
                && let Some(held) = held.entry(tag.to_vec()).or_insert(Some(Vec::new()))
            {
                held.push(stream);
            }
            return;
        }
        if let Some(tag) = buf[..n].strip_prefix(b"keep ") {
            let tag = tag.to_vec();
            while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
            let _ = HELD.lock().map(|mut held| held.insert(tag, None));
            return;
        }
        if n == 0 || stream.write_all(&buf[..n]).is_err() {
            break;
        }
    }
}

/// Creates tap device `tap` with the host address `host`/24 once (`sudo
/// -n`, no password).
fn tap_device(tap: &'static str, host: &str) -> Result<(), String> {
    static READY: OnceLock<Mutex<BTreeMap<&'static str, Result<(), String>>>> = OnceLock::new();
    let ready = READY.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut ready = ready.lock().map_err(|e| e.to_string())?;
    ready
        .entry(tap)
        .or_insert_with(|| {
            let user = Command::new("id")
                .arg("-un")
                .output()
                .map_err(|e| e.to_string())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())?;
            let exists = Command::new("ip")
                .args(["link", "show", tap])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            let cidr = format!("{host}/24");
            let mut steps: Vec<Vec<&str>> = Vec::new();
            if !exists {
                steps.push(vec![
                    "ip", "tuntap", "add", "dev", tap, "mode", "tap", "user", &user,
                ]);
                steps.push(vec!["ip", "addr", "add", &cidr, "dev", tap]);
            }
            steps.push(vec!["ip", "link", "set", tap, "up"]);
            for step in steps {
                let ok = Command::new("sudo")
                    .arg("-n")
                    .args(&step)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !ok {
                    return Err(format!(
                        "no tap device {tap}: `sudo -n {}` failed (needs password-less sudo)",
                        step.join(" ")
                    ));
                }
            }
            Ok(())
        })
        .clone()
}

/// The package an agent installs with `pip` from the fake model server's
/// package index (spec `cell-modules`, "Packages installed by an agent
/// stay private"; task 3.3 of `add-cell-modules`): its index page (PEP
/// 503) and its wheel's path.
const PRIVATE_INDEX: &[u8] = b"GET /simple/rhizo-private/ ";
const PRIVATE_WHEEL: &str = "/files/rhizo_private-1.0-py3-none-any.whl";

/// The index's answer to `request` (content type and body), if it asks
/// for the private package's index page or wheel.
fn index_answer(request: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    if request.starts_with(PRIVATE_INDEX) {
        let page = format!("<a href=\"{PRIVATE_WHEEL}\">rhizo_private-1.0-py3-none-any.whl</a>\n");
        return Some(("text/html", page.into_bytes()));
    }
    let wheel_request = format!("GET {PRIVATE_WHEEL} ");
    request.starts_with(wheel_request.as_bytes()).then(|| {
        let wheel = wheel(&[
            ("rhizo_private.py", b"VALUE = 42\n"),
            (
                "rhizo_private-1.0.dist-info/METADATA",
                b"Metadata-Version: 2.1\nName: rhizo-private\nVersion: 1.0\n",
            ),
            (
                "rhizo_private-1.0.dist-info/WHEEL",
                b"Wheel-Version: 1.0\nGenerator: rhizo\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
            ),
            (
                "rhizo_private-1.0.dist-info/RECORD",
                b"rhizo_private.py,,\nrhizo_private-1.0.dist-info/METADATA,,\n\
                  rhizo_private-1.0.dist-info/WHEEL,,\nrhizo_private-1.0.dist-info/RECORD,,\n",
            ),
        ]);
        ("application/octet-stream", wheel)
    })
}

/// A wheel of `files` (name, contents), its entries stored: a zip file
/// (APPNOTE 6.3), as a builder cell reads it.
pub(crate) fn wheel(files: &[(&str, &[u8])]) -> Vec<u8> {
    let crc32 = |data: &[u8]| {
        !data.iter().fold(!0u32, |mut crc, &b| {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
            crc
        })
    };
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let at = u32::try_from(out.len()).expect("a small wheel");
        let len = u32::try_from(data.len()).expect("a small file");
        let name_len = u16::try_from(name.len()).expect("a short name");
        // Version 2.0, no flags, stored, 1980-01-01 00:00, then the CRC and sizes.
        let common = [
            &20u16.to_le_bytes()[..],
            &0u16.to_le_bytes(),
            &0u16.to_le_bytes(),
            &0u16.to_le_bytes(),
            &0x21u16.to_le_bytes(),
            &crc32(data).to_le_bytes(),
            &len.to_le_bytes(),
            &len.to_le_bytes(),
            &name_len.to_le_bytes(),
        ]
        .concat();
        out.extend(
            [
                &0x0403_4b50u32.to_le_bytes()[..],
                &common,
                &[0; 2],
                name.as_bytes(),
                data,
            ]
            .concat(),
        );
        // Made by 2.0, the same fields, no extra or comment, disk 0, no
        // attributes, and where the entry starts.
        central.extend(
            [
                &0x0201_4b50u32.to_le_bytes()[..],
                &20u16.to_le_bytes(),
                &common,
                &[0; 12],
                &at.to_le_bytes(),
                name.as_bytes(),
            ]
            .concat(),
        );
    }
    let count = u16::try_from(files.len()).expect("a few files");
    let (size, at) = (central.len() as u32, out.len() as u32);
    out.extend(central);
    out.extend(
        [
            &0x0605_4b50u32.to_le_bytes()[..],
            &[0; 4],
            &count.to_le_bytes(),
            &count.to_le_bytes(),
            &size.to_le_bytes(),
            &at.to_le_bytes(),
            &[0; 2],
        ]
        .concat(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_echo_server_echoes() {
        let port = echo_server("127.0.0.1").unwrap();
        assert_eq!(echo_server("127.0.0.1"), Ok(port), "started once");
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"ping").unwrap();
        let mut back = [0u8; 4];
        s.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"ping");
    }

    /// Sends one chat request on `s` and returns the answer's JSON body.
    fn chat(s: &mut TcpStream, body: &str, close: bool) -> serde_json::Value {
        let connection = if close { "Connection: close\r\n" } else { "" };
        let request = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: model\r\n{connection}\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(request.as_bytes()).unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "the server closed early");
            got.extend_from_slice(&buf[..n]);
            if let Some((end, _)) = request_end(&got) {
                assert_eq!(end, got.len(), "one answer");
                break;
            }
        }
        let text = String::from_utf8(got).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
        let (_, body) = text.split_once("\r\n\r\n").unwrap();
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn the_model_answers_on_a_kept_alive_connection_deterministically() {
        let port = llm_server("127.0.0.1", 0).unwrap();
        assert_eq!(llm_server("127.0.0.1", 0), Ok(port), "started once");
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let a = chat(
            &mut s,
            r#"{"messages": [{"role": "user", "content": "hi"}]}"#,
            false,
        );
        // Same conversation, same answer; another, another.
        let b = chat(
            &mut s,
            r#"{"messages": [{"role": "user", "content": "hi"}]}"#,
            false,
        );
        let c = chat(
            &mut s,
            r#"{"messages":[{"content":"ho","role":"user"}]}"#,
            true,
        );
        assert_eq!(a["x_requests_on_connection"], 1);
        assert_eq!(b["x_requests_on_connection"], 2, "the connection was kept");
        let call = |v: &serde_json::Value| v["choices"][0]["message"]["tool_calls"][0].clone();
        assert_eq!(call(&a), call(&b));
        assert_ne!(call(&a), call(&c));
        assert_eq!(call(&a)["function"]["name"], "compute");
        let args: serde_json::Value =
            serde_json::from_str(call(&a)["function"]["arguments"].as_str().unwrap()).unwrap();
        assert!((500..1000).contains(&args["n"].as_u64().unwrap()), "{args}");
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "closed after `Connection: close`");
    }

    #[test]
    fn the_chat_model_calls_the_snippet_tool_then_quotes_it() {
        let port = llm_server("127.0.0.1", 0).unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let system =
            r#"{"role": "system", "content": "You are an agent inside an isolated Rhizo cell."}"#;
        let hi = format!(r#"{{"messages": [{system}, {{"role": "user", "content": "hi"}}]"#);
        let bare = chat(&mut s, &format!("{hi}}}"), false);
        assert_eq!(
            bare["choices"][0]["message"],
            serde_json::json!({ "role": "assistant", "content": "No tools: message 1." })
        );
        let asked = format!(r#"{hi}, "tools": [{{}}]}}"#);
        let a = chat(&mut s, &asked, false);
        let call = &a["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(call["function"]["name"], "run_python");
        let args: serde_json::Value =
            serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
        let code = args["code"].as_str().unwrap();
        assert!(
            code.starts_with("print(sum(i * i for i in range("),
            "{code}"
        );
        let again = chat(&mut s, &asked, false);
        assert_eq!(again["choices"], a["choices"], "deterministic");
        let answered = format!(
            r#"{{"messages": [{system}, {{"role": "user", "content": "hi"}}, {{"role": "tool", "tool_call_id": "c", "content": "a \"quoted\" 42\n"}}], "tools": [{{}}]}}"#
        );
        let b = chat(&mut s, &answered, true);
        assert_eq!(
            b["choices"][0]["message"]["content"],
            r#"The snippet printed a "quoted" 42."#
        );
        assert!(b["choices"][0]["message"]["tool_calls"].is_null());
    }

    #[test]
    fn the_chat_model_ends_a_snippet_with_an_expression_or_writes_its_call_as_text() {
        let port = llm_server("127.0.0.1", 0).unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let ask = |words: &str| {
            format!(
                r#"{{"messages": [{{"role": "system", "content": "You are an agent inside an isolated Rhizo cell."}}, {{"role": "user", "content": "{words}"}}], "tools": [{{}}]}}"#
            )
        };
        let a = chat(
            &mut s,
            &ask("What is the square root of 18 times 8?"),
            false,
        );
        let call = &a["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(call["name"], "run_python");
        let args: serde_json::Value =
            serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            args["code"],
            "import math\nresult = 18 * 8\nsqrt_result = math.sqrt(result)\nsqrt_result"
        );
        let b = chat(&mut s, &ask("Write your call as text: 6 times 7?"), true);
        let message = &b["choices"][0]["message"];
        assert!(message["tool_calls"].is_null());
        assert_eq!(
            message["content"],
            r#"Sure {"name": "run_python", "arguments": {"code": "6 * 7"}}"#
        );
    }

    #[test]
    fn an_answer_in_pieces_is_the_whole_one() {
        let port = llm_server("127.0.0.1", 0).unwrap();
        let ask = |words: &str, more: &str| {
            format!(
                r#"{{"messages": [{{"role": "system", "content": "You are an agent inside an isolated Rhizo cell."}}, {{"role": "user", "content": "{words}"}}], "tools": [{{}}]{more}}}"#
            )
        };
        for words in ["hello", "a marker line", "Answer slowly", "a strange tool"] {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let whole = chat(&mut s, &ask(words, ""), false);
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let body = ask(words, r#", "stream": true"#);
            let head = format!("Connection: close\r\nContent-Length: {}", body.len());
            write!(s, "POST / HTTP/1.1\r\n{head}\r\n\r\n{body}").unwrap();
            go_on();
            let mut got = String::new();
            s.read_to_string(&mut got).unwrap();
            let (mut text, mut calls) = (String::new(), serde_json::Value::Null);
            for data in got.lines().filter_map(|l| l.strip_prefix("data: {")) {
                let piece: serde_json::Value = serde_json::from_str(&format!("{{{data}")).unwrap();
                let delta = &piece["choices"][0]["delta"];
                text += delta["content"].as_str().unwrap_or_default();
                if delta["tool_calls"].is_array() {
                    calls = delta["tool_calls"].clone();
                }
            }
            assert!(got.ends_with("data: [DONE]\n\n\r\n0\r\n\r\n"), "{got}");
            let message = &whole["choices"][0]["message"];
            assert_eq!(text, message["content"].as_str().unwrap_or_default());
            assert_eq!(calls, message["tool_calls"]);
        }
    }

    #[test]
    fn requests_end_after_their_body() {
        assert_eq!(request_end(b"GET / HTTP/1.1\r\n"), None);
        assert_eq!(request_end(b"GET / HTTP/1.1\r\n\r\nGET"), Some((18, false)));
        let post = b"POST / HTTP/1.1\r\ncontent-length: 3\r\nConnection: close\r\n\r\nab";
        assert_eq!(request_end(post), None, "body not complete");
        let mut whole = post.to_vec();
        whole.push(b'c');
        assert_eq!(request_end(&whole), Some((whole.len(), true)));
    }

    #[test]
    fn qemu_guests_reach_the_model_through_the_user_network() {
        let option = llm_option(Vmm::QemuMicrovm, 0).unwrap();
        assert!(option.starts_with("llm=10.0.2.2:"), "{option}");
    }

    #[test]
    fn qemu_machines_get_the_user_network() {
        for vmm in [Vmm::QemuMicrovm, Vmm::QemuQ35, Vmm::QemuVirt] {
            match for_vmm(vmm, Servers::Tests) {
                Network::Qemu { cmdline } => {
                    assert!(cmdline.starts_with(" ip=dhcp echo=10.0.2.2:"), "{cmdline}");
                    assert!(cmdline.contains(" llm=10.0.2.2:"), "{cmdline}");
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
