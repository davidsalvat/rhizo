//! A control kernel on a VMM (spec `control-plane`, design D2 of
//! `add-control-plane`): the VMM's standard output carries the kernel's
//! console text; requests and replies go over the VM's virtio socket device
//! where it has one (change `control-over-vsock`), else over the serial
//! line, the VMM's standard input and output. `rhizo up` keeps one of these
//! behind a socket; the benchmark times requests through one; the `control`
//! test step drives `rhizo` itself against one.
//!
//! A vsock connection presents, before its frames, the secret the kernel
//! gave on the serial line (change `authenticate-control-channel`): any
//! local user may connect to a guest's vsock port on QEMU, but only this
//! process reads the VMM's standard output. The secret is kept in memory
//! only, and its line never reaches the console text.

mod busy;
mod chat;
mod files;
mod images;
mod link;
mod loaded;
mod loads;
mod modules;
mod parts;
mod ports;
mod records;
mod restart;
mod scoped;
mod sheets;
mod timing;
mod transfer;
mod usage;
mod volumes;
mod web;

use chat::*;
pub use link::*;
use loads::*;
use modules::*;
use records::*;
use restart::*;
pub use scoped::*;
pub use timing::*;
pub use transfer::*;

use crate::bench::{Metric, summarize};
use crate::report::Failure;
use crate::vmm::{self, Accel, Guest, RunOptions, Vmm};
use crate::{Profile, Result, arch, build_kernel, report, target_dir, workspace_root};
use rhizo_control::{
    Body, Decoder, Frame, Item, Message, Placement, Request, Run, SECRET_LEN, SECRET_LINE, State,
    VSOCK_PORT,
};
use std::io::{self as stdio, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The host's fake model as the guest on `vmm` reaches it.
fn fake_model(vmm: Vmm) -> Result<String> {
    let bind = match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
        other => crate::hostnet::host_address(other),
    };
    let port = crate::hostnet::llm_server(bind, 0)?;
    Ok(format!(
        "http://{}:{port}",
        crate::hostnet::host_address(vmm)
    ))
}

/// Starts the chat agent against the model at `url` and watches it.
fn chat_agent(vm: &mut Vm, url: &str) -> Result<u32> {
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"cpython".to_vec(),
            files_from: b"cpython-files".to_vec(),
            argv: ["/usr/bin/python3", "/app/agent_chat.py", url, "fake"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    Ok(cell)
}

/// Least memory of module `python` and the module budget of the static
/// chat agent, as `rhizo chat` gives them (design D6 of
/// `add-cell-modules`).
const PYTHON_MEMORY: u64 = 32 << 20;

/// Loads the kernel's CPython serving `repl:python`, frozen at `warm`, as
/// module `python`, as `rhizo chat` does when none is loaded.
fn python_module(vm: &mut Vm) -> Result {
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"cpython".to_vec(),
            files_from: b"cpython-files".to_vec(),
            argv: [
                "/usr/bin/python3",
                "/app/rhizo_module.py",
                "serve",
                "repl:python",
            ]
            .iter()
            .map(|a| a.as_bytes().to_vec())
            .collect(),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    let mut partial = Vec::new();
    while chat_line(vm, cell, &mut partial)? != "warm" {}
    done(vm, &Request::Freeze(cell))?;
    done(
        vm,
        &Request::LoadModule {
            template: cell,
            name: b"python".to_vec(),
            version: b"3.13".to_vec(),
            digest: [0; 64],
            unsigned: true,
            egress: rhizo_control::Egress::None,
            min: rhizo_control::Limits {
                memory: PYTHON_MEMORY,
                cpu_ns: u64::MAX,
                sockets: 2,
                cells: 0,
            },
        },
    )?;
    Ok(())
}

/// Starts the static chat agent (`cells/chat`) against the model at
/// `url`, with the module policy and limits `rhizo chat` gives it, and
/// watches it until it is ready; module `python` must be loaded.
fn static_agent(vm: &mut Vm, url: &str, partial: &mut Vec<u8>) -> Result<u32> {
    use rhizo_control::cell::{Allow, Modules, allow};
    let policy = Modules {
        children: 1,
        memory: PYTHON_MEMORY,
        cpu_ns: u64::MAX,
        sockets: 2,
        host: true,
        entries: vec![Allow {
            module: b"python".to_vec(),
            version: Vec::new(),
            memory: u64::MAX,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            flags: allow::UNSIGNED,
        }],
    };
    let placement = Placement {
        limits: rhizo_control::Limits {
            memory: 2 * PYTHON_MEMORY,
            cpu_ns: u64::MAX,
            sockets: 8,
            cells: 1,
        },
        ..Placement::root()
    };
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"chat".to_vec(),
            argv: ["chat", url, "fake"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            placement,
            modules: Some(Box::new(policy)),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    while chat_line(vm, cell, partial)? != CHAT_READY {}
    Ok(cell)
}

mod expected {
    include!("../../cells/expected.rs");
}

/// The median time of 200 `list`s to the server of the VM in `state`.
fn list_time(state: &Path) -> Result<Duration> {
    let mut client = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let mut times = Vec::new();
    for id in 1..=200 {
        let t0 = Instant::now();
        client
            .write_all(&Request::List.encode(id))
            .map_err(|e| e.to_string())?;
        read_reply(&mut client, id)?;
        times.push(t0.elapsed());
    }
    times.sort_unstable();
    Ok(times[times.len() / 2])
}

/// The process of the background server of the VM in `state`.
fn server_pid(state: &Path) -> Result<i32> {
    let info = std::fs::read_to_string(state.join("state")).map_err(|e| e.to_string())?;
    let pid = info.lines().find_map(|l| l.strip_prefix("pid="));
    pid.and_then(|p| p.parse().ok())
        .ok_or_else(|| "the state names no server".into())
}

/// A client of the socket at `path`, none of whose writes waits longer than
/// `wait` for the server to read.
fn client(path: &Path, wait: Duration) -> Result<UnixStream> {
    let stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
    let limited = stream.set_write_timeout(Some(wait));
    limited.map(|()| stream).map_err(|e| e.to_string())
}

/// Builds the `rhizo` tool (debug) and returns its path.
pub fn build_rhizo() -> Result<PathBuf> {
    crate::cargo(&["build", "-p", "rhizo-cli", "--bin", "rhizo"])?;
    Ok(target_dir().join("debug").join("rhizo"))
}

/// Whether the control frames must take vsock: on a CI runner (`CI` set),
/// on a VMM that has a socket device there (Firecracker, Cloud Hypervisor,
/// and QEMU with KVM, whose runners get `/dev/vhost-vsock`), so that a
/// fallback to the serial line never hides the vsock path (change
/// `authenticate-control-channel`).
fn vsock_required(vmm: Vmm, accel: Accel) -> bool {
    std::env::var_os("CI").is_some() && (vmm.requires_kvm() || accel.uses_kvm())
}

/// The `control` test step (spec `control-plane`): boots `kernel` with
/// `rhizo up` on `vmm` and drives it with `rhizo` as a user would: a
/// program run to its end, an idle cell suspended, resumed, forked, killed
/// and listed, a small cell tree placed, moved, narrowed, suspended,
/// resumed, reached through a scoped socket and killed as one, and the
/// CPython agent against the host's fake model, its transcript checked.
/// First, connections to its vsock without the secret are refused.
pub fn check(vmm: Vmm, accel: Accel, kernel: &Path, rhizo: &Path, reproduce: &str) -> Result {
    strangers_are_refused(vmm, accel, kernel, reproduce)?;
    output_stays_in_its_frames(vmm, accel, kernel, reproduce)?;
    let fail = |why: String| {
        Failure::new("control", "the kernel records each save before it sends it")
            .expected("one `saved` record a save, or none of its bytes sent")
            .actual(why)
            .hint("`Server::send` in `kernel/src/control.rs`")
            .reproduce(reproduce)
            .into_error()
    };
    saves_are_recorded(vmm, accel, kernel).map_err(fail)?;
    no_save_goes_unrecorded(vmm, accel, kernel).map_err(fail)?;
    parts::transfers_go_in_parts(vmm, accel, kernel).map_err(|why| {
        Failure::new(
            "control",
            "saves and loads go in parts, with cells running between them",
        )
        .expected("the operator answered during each, loads refused once their parent ends")
        .actual(why)
        .hint("`Server::part` in `kernel/src/control.rs`")
        .reproduce(reproduce)
        .into_error()
    })?;
    ports::share_the_way(vmm, accel, kernel).map_err(|why| {
        Failure::new("control", "connections to cells' ports share the channel")
            .expected("every byte in its place, a third of a loud cell's for another, and replies")
            .actual(why)
            .hint("`Server::flush` in `kernel/src/control.rs` and `kernel/src/cell/inbound.rs`")
            .reproduce(reproduce)
            .into_error()
    })?;
    let volumes = volumes::check(vmm, accel, kernel)
        .and_then(|()| volumes::commands(vmm, accel, kernel, rhizo));
    volumes.map_err(|why| {
        Failure::new("control", "volumes, asked for in frames and with `rhizo`")
            .expected("what `add-volumes` says of each request")
            .actual(why)
            .hint("`kernel/src/control/volumes.rs`")
            .reproduce(reproduce)
            .into_error()
    })?;
    loaded::check(vmm, accel, kernel).map_err(|why| {
        Failure::new("control", "an image stays loaded, and its runs are apart")
            .expected("cells of it by its digest, for the host alone, none with another's secrets")
            .actual(why)
            .hint("`Server::spawn` in `kernel/src/control.rs` and `kernel/src/cell/start.rs`")
            .reproduce(reproduce)
            .into_error()
    })?;
    let state = target_dir()
        .join("xtask-test")
        .join(arch::current().id())
        .join(format!("control-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state)
        .map_err(|e| format!("cannot create {}: {e}", state.display()))?;
    let log = std::cell::RefCell::new(String::new());
    // `rhizo words`, given `input` on its standard input (passphrases).
    let rhizo_with = |words: &[&str], input: &str| -> Result<(bool, String)> {
        let cannot = |e: stdio::Error| format!("cannot run {}: {e}", rhizo.display());
        let mut child = Command::new(rhizo)
            .arg("--state")
            .arg(&state)
            .args(words)
            // A trust directory, catalogue and signing keys of this run's
            // own, beside the state, which `rhizo down` leaves with its
            // logs only.
            .env("RHIZO_TRUST", state.with_extension("files").join("trust"))
            .env(
                "RHIZO_CATALOGUE",
                state.with_extension("files").join("catalogue"),
            )
            .env("XDG_CONFIG_HOME", state.with_extension("files"))
            .current_dir(workspace_root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(cannot)?;
        // A command that reads nothing ends without it: not an error.
        let _ = child
            .stdin
            .take()
            .expect("piped")
            .write_all(input.as_bytes());
        let out = child.wait_with_output().map_err(cannot)?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        log.borrow_mut()
            .push_str(&format!("$ rhizo {}\n{stdout}{stderr}", words.join(" ")));
        Ok((out.status.success(), format!("{stdout}{stderr}")))
    };
    let rhizo_run = |words: &[&str]| rhizo_with(words, "");
    let fail = |what: &str, expected: &str| {
        let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
        Failure::new("control", what)
            .expected(expected)
            .actual({
                // What rhizo said last first: a summary of the failure shows
                // only its first line.
                let log = log.borrow();
                let last = log
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("");
                format!("{last}\nrhizo said:\n{log}\nconsole:\n{console}")
            })
            .hint("the commands and their output are above, then the kernel's console")
            .reproduce(reproduce)
            .into_error()
    };
    let ok = |words: &[&str]| -> Result<String> {
        match rhizo_run(words)? {
            (true, out) => Ok(out),
            (false, _) => Err(fail(
                &format!("`rhizo {}` failed", words.join(" ")),
                "success",
            )),
        }
    };
    let must = |cond: bool, what: &str, expected: &str| -> Result {
        if cond {
            Ok(())
        } else {
            Err(fail(what, expected))
        }
    };
    let kernel_path = kernel.to_string_lossy().into_owned();
    // Two services on the host (design D7 of `add-cell-hierarchy`): the
    // model endpoint `rhizo up --model` carves out of the deny floor, and
    // another one the floor keeps from every cell.
    let bind = match vmm {
        Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35 => "127.0.0.1",
        other => crate::hostnet::host_address(other),
    };
    let listen = || {
        std::net::TcpListener::bind((bind, 0))
            .and_then(|l| Ok((l.local_addr()?.port(), l)))
            .map_err(|e| format!("cannot listen on {bind}: {e}"))
    };
    let ((model_port, _model), (service_port, _service)) = (listen()?, listen()?);
    let model = format!("{bind}:{model_port}");
    // The package proxy of builder cells (design D5 of `add-cell-modules`),
    // offline, with a state of its own (`rhizo down` leaves this one's logs
    // only), serving one wheel from its cache: the build's lockfile pins it.
    let proxy_state = state.with_extension("proxy");
    let _ = std::fs::remove_dir_all(&proxy_state);
    let cache = proxy_state.join("proxy/cache/sha256");
    std::fs::create_dir_all(&cache)
        .map_err(|e| format!("cannot create {}: {e}", cache.display()))?;
    let wheel_name = "rhizo_demo-1.0-py3-none-any.whl";
    let unpinned = cache.join("unpinned");
    let demo_wheel = crate::hostnet::wheel(&[
        ("rhizo_demo/__init__.py", b"ANSWER = 42\n"),
        (
            "rhizo_demo-1.0.dist-info/METADATA",
            b"Name: rhizo-demo\nVersion: 1.0\n",
        ),
    ]);
    std::fs::write(&unpinned, &demo_wheel)
        .map_err(|e| format!("cannot write {}: {e}", unpinned.display()))?;
    let wheel_sha = crate::cpython::sha256(&unpinned)?;
    let cached = cache.join(&wheel_sha);
    std::fs::rename(&unpinned, &cached)
        .and_then(|()| std::fs::write(cached.with_extension("name"), wheel_name))
        .map_err(|e| format!("cannot seed {}: {e}", cache.display()))?;
    let lock = format!("rhizo-demo==1.0 \\\n    --hash=sha256:{wheel_sha}\n");
    let lock_path = proxy_state.join("lock.txt");
    std::fs::write(&lock_path, &lock)
        .map_err(|e| format!("cannot write {}: {e}", lock_path.display()))?;
    let listen_at = format!("{bind}:0");
    // Its lines go to the log as `proxy| `, apart from the chats'.
    let proxy_log = std::cell::RefCell::new(String::new());
    let proxy_lines = || {
        log.borrow_mut()
            .push_str(&proxy_log.take().replace("chat| ", "proxy| "));
    };
    let proxy = Chat::start(
        rhizo,
        &proxy_state,
        &[
            "proxy",
            "--lock",
            &lock_path.to_string_lossy(),
            "--listen",
            &listen_at,
            "--build",
            "control",
            "--offline",
        ],
        &proxy_log,
    )?;
    let proxy = std::cell::RefCell::new(Some(proxy));
    let started = proxy
        .borrow_mut()
        .as_mut()
        .map(|p| p.until("build control: index http://"));
    proxy_lines();
    let started = started.expect("the proxy was just started")?;
    // Ends the standalone proxy once (closing its input), checking its
    // summary.
    let end_proxy = || -> Result {
        let Some(running) = proxy.borrow_mut().take() else {
            return Ok(());
        };
        let ended = running.finish();
        proxy_lines();
        let (_, ended) = ended.map_err(|e| fail(&e, "`rhizo proxy` ends when its input closes"))?;
        must(
            ended.contains("build control ended: ") && ended.contains(" 0 denied"),
            "`rhizo proxy` ends the build when its input closes, having denied nothing",
            "`build control ended: N served, 0 denied, ...`",
        )
    };
    let (proxy_port, token) = started
        .rsplit_once(&format!("http://{bind}:"))
        .and_then(|(_, rest)| rest.trim_end().strip_suffix("/simple/"))
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| format!("`rhizo proxy` names no index: {started}"))?;
    let (proxy_port, token) = (proxy_port.to_string(), token.to_string());
    let index = format!("{bind}:{proxy_port}");
    let up_with = |options: &[&str]| {
        let mut args = vec!["up", "--vmm", vmm.id(), "--arch", arch::current().id()];
        args.extend(["--accel", accel.id(), "--kernel", &kernel_path]);
        args.extend(options);
        ok(&args)
    };
    let up = || {
        up_with(&[
            "--model",
            &model,
            "--accelerator",
            "fake",
            "--index",
            &index,
        ])
    };
    // A plain `rhizo up`, as a user's: its VMM alone on the host.
    up_with(&[])?;
    let started = server_starts(&state);
    ok(&["down"])?;
    must(
        started.as_deref() == Ok("no listener, 1 child, nothing built"),
        &format!("`rhizo up` starts its VMM and nothing else (it started: {started:?})"),
        "no listener, 1 child, nothing built",
    )?;
    // The audit log of the next one is read from its start.
    std::fs::remove_dir_all(&state)
        .map_err(|e| format!("cannot remove {}: {e}", state.display()))?;
    let started = up()?;
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    must(
        !console.contains(SECRET_LINE),
        "the vsock secret stays out of the console log",
        "no secret line in `console.log`",
    )?;
    must(
        !vsock_required(vmm, accel) || console.contains("[rhizo] control frames over vsock"),
        "on a CI runner `rhizo up` carries the control frames over vsock",
        "`[rhizo] control frames over vsock` in `console.log`",
    )?;
    let mode = std::fs::metadata(&state).map_or(0, |m| {
        std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777
    });
    must(
        mode == 0o700,
        "`rhizo up` keeps its state directory to its user",
        "mode 0700",
    )?;
    // Saved snapshots live beside the state, which `down` empties.
    let files = state.with_extension("files");
    let _ = std::fs::remove_dir_all(&files);
    std::fs::create_dir_all(&files)
        .map_err(|e| format!("cannot create {}: {e}", files.display()))?;
    // Whether the scenario loaded model sessions into a VM of its own.
    let restarted = std::cell::Cell::new(false);
    let scenario = || -> Result {
        // A program the kernel holds, shown to its end.
        let out = ok(&["run", "hello"])?;
        let hello = expected::PROGRAMS
            .iter()
            .find(|p| p.0 == "hello")
            .map_or("", |p| p.1);
        must(
            out.contains(hello) && out.contains(" exited 0"),
            "`rhizo run hello` shows the cell's output and its exit",
            &format!("{hello:?} and `exited 0`"),
        )?;
        // The kernel's report of what it does not see (change
        // `contain-speculation`) is taken from its console before any cell
        // runs: `rhizo up` said it and recorded it if and only if it is
        // there, and a cell printing that very line changes nothing.
        const REPORT: &str = "rhizo: speculation: not visible to this kernel: ";
        let reported = usize::from(console.lines().any(|l| l.starts_with(REPORT)));
        let reports = |when: &str| -> Result {
            let out = ok(&["audit", "tail"])?;
            must(
                out.matches("host kernel-report").count() == reported,
                &format!("the audit log holds the kernel's own report, {when}"),
                &format!("{reported} `kernel-report` records"),
            )
        };
        must(
            started.contains("a VM each") == (reported == 1),
            "`rhizo up` repeats what the kernel does not see, with what to do",
            "a warning if and only if the kernel's console has the report",
        )?;
        reports("after `rhizo up`")?;
        images::check(&files, (rhizo, &state), &rhizo_run)
            .map_err(|e| fail(&e, "cells of a saved image, loaded once"))?;
        sheets::check(&files, &ok, &rhizo_run)
            .map_err(|e| fail(&e, "a cell is what its sheet says"))?;
        sheets::tested(&files, &ok, &rhizo_run)
            .map_err(|e| fail(&e, "a sheet's checks are compared"))?;
        sheets::groups(&files, &ok, &rhizo_run)
            .map_err(|e| fail(&e, "a group within its totals and its rules"))?;
        let state_file = || std::fs::read(state.join("state")).unwrap_or_default();
        let before = state_file();
        let forged = format!("/spill={REPORT}a predictor barrier\n");
        let out = ok(&["run", "spill", "--file", &forged])?;
        must(
            out.contains(REPORT),
            "a cell prints the line the kernel's report has",
            "the line in the cell's output",
        )?;
        must(
            state_file() == before,
            "a cell printing the kernel's report changes no state",
            "the state file as `rhizo up` left it",
        )?;
        reports("after a cell printed one")?;
        // An idle cell through every operation.
        let out = ok(&["run", "idle", "--detach"])?;
        let cell = out
            .split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .filter(|id| id.parse::<u32>().is_ok())
            .ok_or_else(|| fail("`rhizo run --detach` names the cell", "`cell N started`"))?
            .to_string();
        let line_of = |out: &str, id: &str, state: &str| {
            out.lines()
                .any(|l| l.split_whitespace().next() == Some(id) && l.contains(state))
        };
        let out = ok(&["suspend", &cell])?;
        must(
            out.contains(&format!("suspended {cell} (")) && out.contains("round trip"),
            "`rhizo suspend` reports the snapshot and its times",
            "`suspended N (... KiB snapshot) in ... (round trip ...)`",
        )?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &cell, "suspended"),
            "`rhizo ps` lists the suspended cell",
            "a line `N suspended (...) idle`",
        )?;
        ok(&["resume", &cell])?;
        let out = ok(&["fork", &cell, "2"])?;
        let children: Vec<String> = out
            .split(['[', ']'])
            .nth(1)
            .unwrap_or_default()
            .split(", ")
            .filter(|c| !c.is_empty())
            .map(String::from)
            .collect();
        must(
            children.len() == 2,
            "`rhizo fork N 2` makes two cells",
            "`forked N into [A, B]`",
        )?;
        // A resume takes no identifier: the children are the next two.
        let n: u32 = cell.parse().unwrap_or_default();
        must(
            children == [(n + 1).to_string(), (n + 2).to_string()],
            "a fork's cells take the next identifiers, after a suspend and resume",
            &format!("`forked {n} into [{}, {}]`", n + 1, n + 2),
        )?;
        for c in children.iter().chain([&cell]) {
            ok(&["kill", c])?;
        }
        let out = ok(&["ps"])?;
        must(
            children
                .iter()
                .chain([&cell])
                .all(|c| line_of(&out, c, "killed")),
            "`rhizo ps` lists the killed cells",
            "a `killed` line for the cell and both children",
        )?;
        ok(&["kill", &cell])?;
        let out = ok(&["ps"])?;
        must(
            !line_of(&out, &cell, ""),
            "killing an ended cell forgets it",
            "no line for it in `rhizo ps`",
        )?;
        let refused = |words: &[&str]| -> Result {
            let (succeeded, _) = rhizo_run(words)?;
            must(
                !succeeded,
                &format!("`rhizo {}` is refused", words.join(" ")),
                "a failure",
            )
        };
        refused(&["suspend", "99999"])?;
        refused(&["run", "no-such-program"])?;
        let out = ok(&["run", "idle", "--detach"])?;
        let idle = out
            .split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_default()
            .to_string();
        refused(&["resume", &idle])?;
        ok(&["kill", &idle])?;
        let attach_until = |cell: &str, end: &str| {
            let attached = std::cell::RefCell::new(String::new());
            let seen = Chat::start(rhizo, &state, &["attach", cell], &attached)
                .and_then(|mut c| c.until(end));
            log.borrow_mut()
                .push_str(&attached.borrow().replace("chat| ", "attach| "));
            seen.map_err(|e| fail(&e, end))
        };
        // Signals from the host (design D9 of `add-signals`): a cell with a
        // handler takes SIGTERM and exits by itself; one without ends by
        // it, and its end names the signal; a suspended cell holds one
        // until it is resumed, and SIGKILL ends it at once; with `--tree`,
        // a suspended parent's SIGKILL leaves the rest still answered for.
        let detached = |words: &[&str]| -> Result<String> {
            let out = ok(words)?;
            let cell = out.split("cell ").nth(1).and_then(|r| r.split(' ').next());
            Ok(cell.unwrap_or_default().to_string())
        };
        let handler = detached(&["run", "peers", "--detach", "--", "target"])?;
        attach_until(&handler, "ready")?;
        let out = ok(&["kill", "--signal", "TERM", &handler])?;
        must(
            out.contains(&format!("sent signal 15 to {handler} in")),
            "`rhizo kill --signal TERM` reaches a running cell",
            "`sent signal 15 to N in ...`",
        )?;
        let out = ok(&["attach", &handler])?;
        must(
            out.contains("SIGTERM from 0 uid 0 code 128") && out.contains(" exited 0"),
            "a cell's handler takes the host's SIGTERM, from nobody of its domain",
            "`SIGTERM from 0 uid 0 code 128` (SI_KERNEL), then `exited 0`",
        )?;
        let plain = detached(&["run", "idle", "--detach"])?;
        ok(&["kill", "--signal", "TERM", &plain])?;
        let out = ok(&["attach", &plain])?;
        must(
            out.contains(&format!("cell {plain} killed by signal 15")),
            "a cell without a handler ends by the host's SIGTERM, which its end names",
            "`cell N killed by signal 15`",
        )?;
        let held = detached(&["run", "idle", "--detach"])?;
        ok(&["suspend", &held])?;
        let out = ok(&["kill", "--signal", "TERM", &held])?;
        must(
            out.contains(&format!(
                "signal 15 pending in suspended {held} until resumed"
            )),
            "a suspended cell holds the host's signal, and the reply says so",
            "`signal 15 pending in suspended N until resumed`",
        )?;
        let file = files.join("held.rhz").to_string_lossy().into_owned();
        ok(&["save", &held, &file])?;
        ok(&["resume", &held])?;
        let out = ok(&["attach", &held])?;
        must(
            out.contains(&format!("cell {held} killed by signal 15")),
            "a held signal is delivered at the resume",
            "`cell N killed by signal 15`",
        )?;
        let out = ok(&["load", &file])?;
        let saved = out
            .split_once(" as suspended cell ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .map(String::from)
            .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
        ok(&["resume", &saved])?;
        let out = ok(&["attach", &saved])?;
        must(
            out.contains(&format!("cell {saved} killed by signal 15")),
            "a held signal is in the file `rhizo save` writes",
            "`cell N killed by signal 15`",
        )?;
        let parent = detached(&[
            "run",
            "idle",
            "--detach",
            "--mem",
            "32M",
            "--sockets",
            "2",
            "--cells",
            "1",
        ])?;
        let child = detached(&[
            "run",
            "idle",
            "--detach",
            "--parent",
            &parent,
            "--mem",
            "8M",
            "--sockets",
            "1",
            "--cells",
            "0",
        ])?;
        ok(&["suspend", &parent])?;
        let out = ok(&["kill", "--signal", "KILL", &parent, "--tree"])?;
        must(
            out.contains(&format!("sent signal 9 to {parent}")),
            "`rhizo kill --signal KILL --tree` ends a suspended parent at once and answers",
            "`sent signal 9 to N...`",
        )?;
        let out = ok(&["ps"])?;
        must(
            [&parent, &child].iter().all(|c| line_of(&out, c, "killed")),
            "the suspended parent and its running child are killed",
            "a `killed` line for each",
        )?;
        for c in [&handler, &plain, &held, &saved, &parent, &child] {
            ok(&["kill", c])?; // forget it
        }
        // A subtree of more cells than the audit ring holds records of
        // (64 KiB, about 780 of one per cell) takes one record, and a
        // denial just after it is still in the log. `SIGWINCH`, which
        // `idle` ignores, leaves them running.
        let wide = detached(&[
            "run",
            "idle",
            "--detach",
            "--mem",
            "152M",
            "--sockets",
            "0",
            "--cells",
            "800",
        ])?;
        let source = detached(&["run", "idle", "--detach", "--sockets", "0"])?;
        ok(&["freeze", &source])?;
        ok(&[
            "fork",
            &source,
            "800",
            "--parent",
            &wide,
            "--mem",
            "192K",
            "--sockets",
            "0",
            "--cells",
            "0",
        ])?;
        let out = ok(&["kill", "--signal", "WINCH", &wide, "--tree"])?;
        must(
            out.contains("sent signal 28 to ") && out.matches(", ").count() == 800,
            "`rhizo kill --signal --tree` reaches a subtree of 801 cells",
            "`sent signal 28 to` 801 cells",
        )?;
        let beyond = [
            "run",
            "idle",
            "--parent",
            &wide,
            "--mem",
            "1G",
            "--sockets",
            "0",
        ];
        let (ran, _) = rhizo_run(&beyond)?;
        must(
            !ran,
            "a child beyond its parent's budget is refused",
            "a failure",
        )?;
        let tail = |kind: &str, what: &str| -> Result<String> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let out = ok(&["audit", "tail", "--kind", kind])?;
                if out.contains(what) || Instant::now() > deadline {
                    return Ok(out);
                }
                thread::sleep(Duration::from_millis(100));
            }
        };
        let under = format!("run under cell {wide}: ");
        let denied = tail("tree-denied", &under)?;
        must(
            denied.contains(&under),
            "a denial just after a signal to 801 cells is in the audit log",
            "a `tree-denied` line for `run under cell N`",
        )?;
        let whole = format!("signal 28 from the host to the subtree of cell {wide}: 801 sent");
        let signaled = tail("signaled", &whole)?;
        must(
            signaled.contains(&whole) && signaled.matches("signal 28 ").count() == 1,
            "a signal to a subtree is one audit record",
            &format!("one `signaled` line: `{whole}`"),
        )?;
        ok(&["kill", &wide, "--tree"])?;
        ok(&["kill", &source])?;
        // A CPU profile at `run` (change `add-cpu-profile`): `baseline`
        // runs where this CPU can hide features, and is refused with the
        // reason where it cannot (QEMU's emulation on x86_64).
        let (ran, out) = rhizo_run(&["run", "hello", "--cpu-profile", "baseline"])?;
        must(
            (ran && out.contains(" exited 0"))
                || (!ran && out.contains("this CPU cannot hide CPUID features from cells")),
            "`rhizo run --cpu-profile baseline` runs or says why this CPU cannot",
            "`exited 0`, or the refusal's reason",
        )?;
        refused(&["run", "hello", "--cpu-profile", "fast"])?;
        // The cell tree (protocol version 4, spec `control-plane`): an
        // agent, two helpers under it with egress `none`, and a cell of
        // another domain.
        let started = |out: String| {
            out.split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or_default()
                .to_string()
        };
        let detached = |more: &[&str]| -> Result<String> {
            let mut words = vec!["run", "idle", "--detach"];
            words.extend_from_slice(more);
            ok(&words).map(started)
        };
        let agent = detached(&[
            "--label",
            "agent",
            "--mem",
            "64M",
            "--sockets",
            "8",
            "--cells",
            "4",
        ])?;
        let helper = |label: &'static str| {
            detached(&[
                "--parent",
                &agent,
                "--label",
                label,
                "--egress",
                "none",
                "--mem",
                "8M",
                "--sockets",
                "2",
                "--cells",
                "0",
            ])
        };
        let (tools, search) = (helper("tools")?, helper("search")?);
        let other = detached(&[])?;
        // A row of `ps --tree`: the cell, `indent` deep, with `what` in it.
        let row = |out: &str, id: &str, indent: usize, what: &[&str]| {
            out.lines().any(|l| {
                l.len() > indent
                    && l[..indent].trim().is_empty()
                    && l[indent..].split_whitespace().next() == Some(id)
                    && what.iter().all(|w| l.contains(w))
            })
        };
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &agent, 0, &["agent", "mem 64M, 8 sockets, 4 cells"])
                && row(
                    &out,
                    &tools,
                    2,
                    &["tools", "none", "mem 8M, 2 sockets, 0 cells"],
                )
                && row(&out, &search, 2, &["search", "none", "mem 8M"])
                && row(
                    &out,
                    &other,
                    0,
                    &["idle", "mem up to 75% of free (default)"],
                ),
            "`rhizo ps --tree` shows both helpers indented under the agent with their egress \
             and limits, and what a cell without a memory limit may take",
            "the agent's row, then `tools` and `search` two spaces in, and `(default)`",
        )?;
        let refused_with = |words: &[&str], why: &str| -> Result {
            let (succeeded, out) = rhizo_run(words)?;
            must(
                !succeeded && out.contains(why),
                &format!("`rhizo {}` is refused with the reason", words.join(" ")),
                why,
            )
        };
        refused_with(&["run", "idle", "--parent", "99999"], "no such cell")?;
        refused_with(
            &[
                "run",
                "idle",
                "--parent",
                &agent,
                "--mem",
                "1G",
                "--sockets",
                "1",
                "--cells",
                "0",
            ],
            "free budget",
        )?;
        // Moves and policies.
        ok(&["reparent", &search, "--to", "root"])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &search, 0, &["search"]),
            "`rhizo reparent --to root` makes the helper a root",
            "its row not indented",
        )?;
        ok(&["reparent", &search, "--to", &agent])?;
        // Protocol 5: a CPU set on `reparent` to a root (this VM's one CPU
        // has none to give), and the adds waiting for the operator (none
        // yet).
        refused_with(
            &["reparent", &search, "--to", "root", "--cpus", "1"],
            "an exclusive CPU set for a root",
        )?;
        let out = ok(&["approvals"])?;
        must(
            out.contains("0 waiting"),
            "`rhizo approvals` lists the adds waiting for the operator",
            "`0 waiting`",
        )?;
        for answer in ["approve", "deny"] {
            refused_with(
                &[answer, "7"],
                "no add waits for the operator as approval 7",
            )?;
        }
        modules_part(&ModulesPart {
            ok: &ok,
            must: &must,
            refused_with: &refused_with,
            started: &started,
            files: &files,
            rhizo,
            state: &state,
        })?;
        ok(&["policy", &agent, "--egress", "tcp:10.0.2.2:9"])?;
        ok(&[
            "policy",
            &tools,
            "--egress",
            "tcp:10.0.2.2:9",
            "--mem",
            "4M",
        ])?;
        refused_with(&["policy", &tools, "--egress", "full"], "not allowed")?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &tools, 2, &["tcp:10.0.2.2/32:9", "mem 4M"]),
            "`rhizo policy` narrows the helper's egress and limits",
            "`tcp:10.0.2.2/32:9` and `mem 4M` in its row",
        )?;
        // The subtree as one.
        let out = ok(&["suspend", &agent, "--tree"])?;
        must(
            [&agent, &tools, &search]
                .iter()
                .all(|c| out.contains(c.as_str())),
            "`rhizo suspend --tree` suspends the agent and both helpers",
            "the three cells",
        )?;
        let out = ok(&["ps"])?;
        must(
            [&agent, &tools, &search]
                .iter()
                .all(|c| line_of(&out, c, "suspended"))
                && line_of(&out, &other, "running"),
            "the subtree is suspended, the other domain runs on",
            "`suspended` for the three, `running` for the other",
        )?;
        ok(&["resume", &agent, "--tree"])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &tools, 2, &["running", "tools"]) && row(&out, &agent, 0, &["running"]),
            "`rhizo resume --tree` resumes them where they were",
            "the helpers running under the agent",
        )?;
        // A save writes the limits as they are now, not as they were at
        // the suspension (design D5 of `add-budgets-v2`).
        let narrowed = detached(&["--mem", "32M"])?;
        ok(&["suspend", &narrowed])?;
        ok(&["policy", &narrowed, "--mem", "16M"])?;
        let file = files.join("narrowed.rhz").to_string_lossy().into_owned();
        ok(&["save", &narrowed, &file])?;
        ok(&["kill", &narrowed])?;
        let out = ok(&["load", &file])?;
        let loaded = out
            .split_once(" as suspended cell ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .map(String::from)
            .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
        ok(&["resume", &loaded])?;
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, &loaded, 0, &["mem 16M"]),
            "a suspended cell's limits changed before `rhizo save` reach its file",
            "`mem 16M` in the loaded cell's row",
        )?;
        ok(&["kill", &loaded])?;
        // Publishing templates (spec `control-plane`, design D21 of
        // `add-cell-hierarchy`): copies of a template placed in other
        // domains share its memory once it is published, and are full
        // copies once it is withdrawn; a fork as a root stays in its
        // domain and shares it anyway.
        let free_mib = || -> Result<f64> {
            let out = ok(&["stats"])?;
            out.split("memory: ")
                .nth(1)
                .and_then(|rest| rest.split(" MiB free").next())
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| fail("`rhizo stats` gives free memory", "`memory: N MiB free`"))
        };
        let start = free_mib()?;
        let held = ok(&["run", "scoped", "--detach", "--", "hold", "16"]).map(started)?;
        // Its memory is taken when it is mapped, before it is written: a
        // cell frozen in between has copies that go on writing.
        attach_until(&held, "ready")?;
        must(
            start - free_mib()? >= 15.0,
            "the template's cell writes its 16 MiB",
            "16 MiB taken",
        )?;
        ok(&["freeze", &held])?;
        refused_with(&["publish", &other], "not a template")?;
        // Reserved roots the machine holds together (design D4: admitted
        // against its memory, with the agent).
        let domain = || detached(&["--mem", "32M", "--sockets", "2", "--cells", "4"]);
        let (a, b, c) = (domain()?, domain()?, domain()?);
        // Memory one copy placed under `parent` takes, in MiB. A copy takes
        // its frames out of what its parent's limit sets aside, which is not
        // free already. So both limits are brought down to about what the
        // cells hold whenever the free memory is read, and at most 2 MiB are
        // set aside: a limit below what the copy holds is refused.
        let limit = |cell: &str, mem: &str| ok(&["policy", cell, "--mem", mem]).map(drop);
        let copy_under = |parent: &str| -> Result<(String, f64)> {
            limit(parent, "64K")?;
            let before = free_mib()?;
            limit(parent, "32M")?;
            let out = ok(&[
                "fork",
                &held,
                "--parent",
                parent,
                "--mem",
                "24M",
                "--sockets",
                "1",
                "--cells",
                "0",
            ])?;
            let copy = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
            if rhizo_run(&["policy", &copy, "--mem", "2M"])?.0 {
                limit(parent, "2112K")?;
            } else {
                limit(&copy, "18M")?;
                limit(parent, "18496K")?;
            }
            Ok((copy, before - free_mib()?))
        };
        let before = free_mib()?;
        let out = ok(&["fork", &held])?;
        let root_copy = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
        must(
            before - free_mib()? < 4.0,
            "a copy of an unpublished template as a root stays in its domain and shares it",
            "less than 4 MiB",
        )?;
        ok(&["kill", &root_copy])?;
        ok(&["publish", &held])?;
        let (in_a, took_a) = copy_under(&a)?;
        let (in_b, took_b) = copy_under(&b)?;
        must(
            took_a < 4.0 && took_b < 4.0,
            "copies of a published template in two other domains share its 16 MiB",
            "less than 4 MiB each",
        )?;
        ok(&["withdraw", &held])?;
        refused_with(&["withdraw", &held], "not published")?;
        let (in_c, took_c) = copy_under(&c)?;
        must(
            took_c >= 15.0,
            "after `rhizo withdraw` a copy placed in another domain is a full copy",
            "16 MiB more",
        )?;
        for cell in [&in_a, &in_b, &in_c, &a, &b, &c, &held] {
            ok(&["kill", cell])?;
        }
        // Scoped access: a client of a socket scoped to the agent kills
        // the agent's child, and is refused the cell of another domain,
        // and a rule with a prefix over 32 (spec `control-plane`).
        let id = |s: &str| s.parse::<u32>().unwrap_or(0);
        let scope = Scope::start(rhizo, &state, id(&agent))?;
        let scoped = (|| -> Result<Vec<Message>> {
            let mut stream = scope.connect()?;
            scoped_transfers(
                rhizo,
                (&state, vmm),
                &mut stream,
                [id(&agent), id(&search), id(&other)],
                &free_mib,
            )?;
            let wide = Request::Run(Run {
                image: b"idle".to_vec(),
                placement: Placement {
                    parent: id(&agent),
                    egress: rhizo_control::Egress::Rules(vec![rhizo_control::Rule {
                        proto: rhizo_control::Proto::Tcp,
                        addr: [10, 0, 2, 2],
                        prefix: 33,
                        lo: 9,
                        hi: 9,
                        opens: false,
                    }]),
                    ..Placement::root()
                },
                ..Run::default()
            });
            let requests = [Request::Kill(id(&tools)), Request::Kill(id(&other)), wide];
            let mut replies = Vec::new();
            for (k, request) in requests.iter().enumerate() {
                stream
                    .write_all(&request.encode(k as u32 + 1))
                    .map_err(|e| e.to_string())?;
                replies.push(read_reply(&mut stream, k as u32 + 1)?);
            }
            Ok(replies)
        })();
        drop(scope);
        let replies = scoped.map_err(|e| fail(&e, "replies on the scoped socket"))?;
        let refused_because = |m: &Message, error: rhizo_control::Error, why: &str| {
            matches!(m, Message::Failed { error: e, message, .. }
                if *e == error && String::from_utf8_lossy(message).contains(why))
        };
        must(
            matches!(replies[0], Message::Done { .. })
                && refused_because(&replies[1], rhizo_control::Error::Denied, "outside")
                && refused_because(&replies[2], rhizo_control::Error::Invalid, "prefix 33"),
            &format!("scoped to {agent}: kill {tools}, kill {other}, a rule /33: {replies:?}"),
            "the first done, the second refused as outside, the third with `prefix 33`",
        )?;
        let big = ok(&[
            "run", "scoped", "--detach", "--mem", "64M", "--cells", "1", "--", "hold", "16",
        ])
        .map(started)?;
        attach_until(&big, "ready")?;
        slow_clients(rhizo, &state, &ok, id(&big))
            .map_err(|e| fail(&e, "a scoped client's pace holds up nobody"))?;
        // Both refusals are in the audit log, which `rhizo audit tail`
        // shows, and its chain holds (design D18 of `add-cell-hierarchy`).
        // The kernel sends records unasked, right after the reply.
        let scope_denial = format!("kill cell {other}, scoped to cell {agent}");
        let widening = format!("policy cell {tools}: it widens");
        let deadline = Instant::now() + Duration::from_secs(10);
        let out = loop {
            let out = ok(&["audit", "tail"])?;
            let seen = out.lines().any(|l| {
                l.contains("scope-denied")
                    && l.contains(&format!("cell {agent} "))
                    && l.contains(&scope_denial)
            }) && out
                .lines()
                .any(|l| l.contains("tree-denied") && l.contains(&widening));
            if seen || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            out.lines()
                .any(|l| l.contains("scope-denied") && l.contains(&scope_denial)),
            "`rhizo audit tail` shows the scoped kill refused, naming the scope's cell",
            &format!("a `scope-denied` line for cell {agent} with `{scope_denial}`"),
        )?;
        must(
            out.lines()
                .any(|l| l.contains("tree-denied") && l.contains(&widening)),
            "`rhizo audit tail` shows the widening policy refused",
            &format!("a `tree-denied` line with `{widening}`"),
        )?;
        // A scoped transfer names where the kernel connected (design D3 of
        // `scoped-transfers`).
        let went = format!("save cell {search}, scoped to cell {agent}, to ");
        let to = out.lines().find_map(|l| l.split_once(&went));
        must(
            to.is_some_and(|(_, to)| to.trim().parse::<std::net::SocketAddrV4>().is_ok()),
            "`rhizo audit tail` shows where a scoped save went, and no token",
            &format!("`{went}`, an address and a port, and nothing after them"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "scope-denied"])?;
        must(
            !out.is_empty() && out.lines().all(|l| l.contains("scope-denied")),
            "`rhizo audit tail --kind scope-denied` shows only those",
            "only `scope-denied` lines",
        )?;
        let out = ok(&["audit", "verify"])?;
        must(
            out.contains("chain intact"),
            "`rhizo audit verify` finds the chain intact",
            "`chain intact`",
        )?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &tools, "killed") && line_of(&out, &other, "running"),
            "the scoped kill ended the child, and the other domain's cell runs on",
            "`killed` for the helper, `running` for the other",
        )?;
        refused_with(&["freeze", &tools], "it was killed")?;
        // No new cell of a scoped client leaves the subtree when its parent
        // ends; one the operator started so does. After the audit's checks:
        // these refusals would fold into the one above.
        let run_under = |parent: &str, more: &[&str]| -> Result<u32> {
            let small = [
                "run",
                "idle",
                "--parent",
                parent,
                "--sockets",
                "0",
                "--detach",
            ];
            ok(&[&small[..], more].concat()).map(|out| id(&started(out)))
        };
        let operator = || -> Result<(u32, u32)> {
            let above = run_under(&agent, &["--mem", "8M", "--cells", "1"])?;
            let promote = ["--mem", "4M", "--cells", "0", "--on-parent-end", "promote"];
            Ok((above, run_under(&above.to_string(), &promote)?))
        };
        let scope = Scope::start(rhizo, &state, id(&agent))?;
        let leaver = scope
            .connect()
            .and_then(|mut stream| scoped_promotions(&mut stream, id(&agent), &operator))
            .map_err(|e| {
                fail(
                    &e,
                    "refused as denied, and the operator's promotion as before",
                )
            })?;
        drop(scope);
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &leaver.to_string(), "running"),
            "a cell the operator started with `--on-parent-end promote` outlives its parent",
            &format!("a line `{leaver} running ...`"),
        )?;
        ok(&["kill", &leaver.to_string()])?;
        // The whole subtree ends.
        ok(&["kill", &agent, "--tree"])?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &agent, "killed") && line_of(&out, &search, "killed"),
            "`rhizo kill --tree` ends the agent and its helper",
            "`killed` for both",
        )?;
        for c in [&agent, &tools, &search] {
            ok(&["kill", c])?; // forget it
        }
        ok(&["kill", &other])?;
        waiting_loads(rhizo, &state, &ok).map_err(|e| fail(&e, "what waits is bounded"))?;
        let idle = || -> Result<u32> {
            let limits = ["--mem", "32M", "--cells", "20", "--sockets", "0"];
            cell_in(&ok(&[&["run", "idle", "--detach"], &limits[..]].concat())?)
        };
        let roots = [idle()?, idle()?, idle()?];
        let longest = busy::loads_hold_few_places(vmm, &state, roots)
            .map_err(|e| fail(&e, "loads that do not move hold up no other scope"))?;
        report::text(&format!(
            "  longest wait for a scoped `list` beside two scopes' loads: {longest:?}"
        ));
        for root in roots {
            ok(&["kill", &root.to_string()])?;
        }
        usage::cells_use(rhizo, &state, &ok)
            .map_err(|e| fail(&e, "`rhizo stats` shows what each cell uses"))?;
        usage::copies_use(&ok)
            .map_err(|e| fail(&e, "a limited copy counts the pages it writes"))?;
        files::are_read(&state, &ok).map_err(|e| fail(&e, "the host reads a cell's files"))?;
        long_lists(rhizo, &state, &ok).map_err(|e| fail(&e, "a long list comes whole"))?;
        ended_rows(rhizo, &state, &ok).map_err(|e| fail(&e, "each domain keeps its share"))?;
        // Host grants (spec `control-plane`, "Grant and revoke from the
        // host", task 2.7 of `add-cell-hierarchy`). Every cell waits for
        // its entry to appear, so nothing hangs on the order things run.
        let handles = |words: &[&str]| -> Result<String> {
            let mut all = vec!["run", "handles", "--detach", "--"];
            all.extend_from_slice(words);
            ok(&all).map(started)
        };
        let granted = |out: &str| -> Result<Vec<String>> {
            let ids: Vec<String> = out
                .lines()
                .filter_map(|l| l.strip_prefix("granted "))
                .filter_map(|rest| rest.split(' ').next())
                .map(String::from)
                .collect();
            if ids.is_empty() {
                return Err(fail(
                    "`rhizo grant` names its grants",
                    "`granted G to cell N: ...`",
                ));
            }
            Ok(ids)
        };
        // A handle on a cell: the holder connects through it once a
        // second one, `go`, tells it to.
        let served = handles(&["serve"])?;
        let client = handles(&["await", "cell/go", "client", "server"])?;
        refused(&[
            "grant", "cell", &client, "--to", &client, "--rights", "control", "--label", "me",
        ])?;
        refused(&[
            "grant", "cell", &served, "--to", "99999", "--rights", "message", "--label", "x",
        ])?;
        refused(&[
            "grant", "cell", &served, "--to", &client, "--rights", "message", "--label", "a/b",
        ])?;
        let out = ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "message", "--label", "server",
        ])?;
        let g = granted(&out)?.remove(0);
        let entry = format!("cell {served} [message] as /run/rhizo/cell/server");
        must(
            out.contains(&format!("granted {g} to cell {client}: {entry}")),
            "`rhizo grant cell` reports the grant",
            &format!("`granted {g} to cell {client}: {entry}`"),
        )?;
        refused(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "server",
        ])?;
        let out = ok(&["grants", &client])?;
        must(
            out.lines().any(|l| {
                l.split_whitespace()
                    .take(3)
                    .eq([g.as_str(), client.as_str(), "host"])
                    && l.contains(&entry)
            }),
            "`rhizo grants N` lists the grant the host made",
            &format!("a row `{g} {client} host - {entry}`"),
        )?;
        let out = ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "spare",
        ])?;
        let spare = granted(&out)?.remove(0);
        ok(&["revoke", &spare])?;
        refused(&["revoke", &spare])?;
        let out = ok(&["grants", &client])?;
        must(
            out.contains(&entry) && !out.contains("/run/rhizo/cell/spare"),
            "a revoked grant leaves the table, and the others stay",
            &format!("`{entry}` and no `spare`"),
        )?;
        ok(&[
            "grant", "cell", &served, "--to", &client, "--rights", "observe", "--label", "go",
        ])?;
        let out = ok(&["attach", &client])?;
        must(
            out.contains("reply pong\n") && out.contains(" exited 0"),
            "a cell granted a handle by the host reaches the cell through it",
            "`reply pong` and `exited 0`",
        )?;
        let out = ok(&["attach", &served])?;
        must(
            out.contains("got ping\n") && out.contains("closed\n"),
            "the cell the handle names gets the message",
            "`got ping` and `closed`",
        )?;
        // A channel between two cells: a message each way, then the host
        // revokes it and both ends read end of file.
        let (a, b) = (
            handles(&["await", "chan/link", "talk", "link"])?,
            handles(&["await", "chan/link", "reply", "link"])?,
        );
        refused(&["grant", "channel", &a, &a, "--label", "link"])?;
        let out = ok(&["grant", "channel", &a, &b, "--label", "link"])?;
        let ends = granted(&out)?;
        must(
            ends.len() == 2 && out.contains("[send,receive] as /run/rhizo/chan/link"),
            "`rhizo grant channel` grants one end to each cell",
            "two `granted` lines, each `[send,receive] as /run/rhizo/chan/link`",
        )?;
        let attached = std::cell::RefCell::new(String::new());
        let talked = (|| -> Result<String> {
            let mut talk = Chat::start(rhizo, &state, &["attach", &a], &attached)?;
            talk.until("reply pong")?;
            if !rhizo_run(&["revoke", &ends[0]])?.0 {
                return Err("`rhizo revoke` failed".into());
            }
            talk.until("then eof")?;
            Ok(talk.finish()?.1)
        })();
        // Not the chat's lines, which the transcript checks below read.
        log.borrow_mut()
            .push_str(&attached.borrow().replace("chat| ", "attach| "));
        let rest = talked.map_err(|e| {
            fail(
                &e,
                "`reply pong`, then `then eof` once the host revokes the channel",
            )
        })?;
        must(
            rest.contains(" exited 0"),
            "the talking end ends once the channel is revoked",
            "`exited 0`",
        )?;
        let out = ok(&["attach", &b])?;
        must(
            out.contains("got ping\nthen eof\n") && out.contains(" exited 0"),
            "the other end got the message and read end of file after the revocation",
            "`got ping`, `then eof` and `exited 0`",
        )?;
        let out = ok(&["grants"])?;
        must(
            !out.lines().any(|l| {
                let holder = l.split_whitespace().nth(1);
                holder == Some(a.as_str()) || holder == Some(b.as_str())
            }),
            "revoking one end of a host channel leaves neither cell a grant",
            &format!("no grant held by cells {a} and {b}"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "granted"])?;
        must(
            out.contains(&format!("grant {g}: a handle on cell")),
            "`rhizo audit tail` shows the grants the host made",
            &format!("a `granted` line with `grant {g}`"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "revoked"])?;
        must(
            out.contains(&format!("grant {spare} ")),
            "`rhizo audit tail` shows the revocations",
            &format!("a `revoked` line with `grant {spare}`"),
        )?;
        ports::through_rhizo(&rhizo_run, &must, &state)?;
        broker_key(&must, &state)?;
        accelerators(&ok, &must, vmm)?;
        // A loaded cell holds no handle until the host binds its labels
        // (spec `snapshots`): saved holding `server`, it is loaded without
        // a binding, then with `--bind server=S:message`, the right its
        // file asks for: without it the load is refused (change
        // `bind-states-the-rights`). `go` starts each.
        let server = handles(&["serve"])?;
        let saved = handles(&["await", "cell/go", "client", "server"])?;
        ok(&[
            "grant",
            "cell",
            &server,
            "--to",
            &saved,
            "--rights",
            "message,control",
            "--label",
            "server",
        ])?;
        ok(&["suspend", &saved])?;
        let file = files.join("bound.rhz").to_string_lossy().into_owned();
        ok(&["save", &saved, &file])?;
        ok(&["kill", &saved])?;
        refused(&[
            "load",
            &file,
            "--bind",
            &format!("nothing={server}:message"),
        ])?;
        refused(&["load", &file, "--bind", "server=99999:message"])?;
        refused_with(
            &["load", &file, "--bind", &format!("server={server}")],
            "the file asks for message,control, and observe was given",
        )?;
        let loaded = |words: &[&str]| -> Result<String> {
            let mut all = vec!["load", file.as_str()];
            all.extend_from_slice(words);
            let out = ok(&all)?;
            if let ["--bind", binding] = words {
                let to = binding.split(['=', ':']).nth(1).unwrap_or_default();
                let line =
                    format!("server on cell {to}: message (the file asked for message,control)\n");
                must(
                    out.contains(&line),
                    "`rhizo load --bind` says the rights given and those the file asked for",
                    &line,
                )?;
            }
            out.split_once(" as suspended cell ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))
        };
        let go = |cell: &str| -> Result<String> {
            ok(&[
                "grant", "cell", &server, "--to", cell, "--rights", "observe", "--label", "go",
            ])?;
            ok(&["attach", cell])
        };
        let unbound = loaded(&[])?;
        ok(&["resume", &unbound])?;
        let out = go(&unbound)?;
        must(
            out.contains("connect -2\n"),
            "a cell loaded without a binding holds no handle",
            "`connect -2` (no entry `cell/server`)",
        )?;
        let binding = format!("server={server}:message,signal");
        let bound = loaded(&["--bind", &binding])?;
        let out = ok(&["grants"])?;
        must(
            !out.lines()
                .any(|l| l.split_whitespace().nth(1) == Some(bound.as_str())),
            "a binding applies when the loaded cell is resumed",
            &format!("no grant held by cell {bound} before its resume"),
        )?;
        ok(&["resume", &bound])?;
        let out = ok(&["grants"])?;
        must(
            out.lines().any(|l| {
                l.split_whitespace().nth(1) == Some(bound.as_str())
                    && l.contains(&format!("cell {server} [message] as "))
            }),
            "a bound handle has the rights `rhizo load` said, and no other the file asked for",
            &format!("cell {bound} holding `cell {server} [message]`"),
        )?;
        let out = go(&bound)?;
        must(
            out.contains("reply pong\n"),
            "`rhizo load --bind` gives the loaded cell its handle again",
            "`reply pong`",
        )?;
        ok(&["attach", &server])?;
        // A binding whose cell ended before the resume: the resume is
        // refused and the cell stays suspended, holding nothing.
        let gone = detached(&[])?;
        let late = loaded(&["--bind", &format!("server={gone}:message")])?;
        ok(&["kill", &gone])?;
        refused(&["resume", &late])?;
        let out = ok(&["ps"])?;
        must(
            line_of(&out, &late, "suspended"),
            "a loaded cell whose binding fails at its resume is suspended again",
            &format!("a line `{late} suspended ...`"),
        )?;
        for c in [
            &served, &server, &client, &a, &b, &unbound, &bound, &gone, &late,
        ] {
            ok(&["kill", c])?; // forget it
        }
        let _ = std::fs::remove_file(&file);
        // A subtree in one file (spec `control-plane`, "Saving a subtree"
        // and "Loading a subtree", task 2.7a of `add-cell-hierarchy`): a
        // cell and its child joined by a host channel, the parent's `ping`
        // queued on it while the child waits for its `go`. The child is
        // promoted at its parent's end (a policy the file keeps), so it
        // ends on its own whichever of the two reads the channel's end
        // first.
        let member = |place: &[&str], mode: &[&str]| -> Result<String> {
            let mut all = vec!["run", "handles", "--detach"];
            all.extend_from_slice(place);
            all.push("--");
            all.extend_from_slice(mode);
            ok(&all).map(started)
        };
        let parent = member(
            &["--mem", "64M", "--sockets", "8", "--cells", "4"],
            &["await", "chan/link", "talk", "link"],
        )?;
        let child = member(
            &[
                "--parent",
                &parent,
                "--mem",
                "16M",
                "--sockets",
                "4",
                "--cells",
                "0",
                "--on-parent-end",
                "promote",
            ],
            &["await", "cell/go", "reply", "link"],
        )?;
        // `rhizo attach` while each step acts, then reads up to its line;
        // with `to_end`, to the cell's end. Its lines go to the log, not as
        // the chat's, which the transcript checks below read.
        type Step<'a> = (&'a dyn Fn() -> Result, &'a str);
        let attach = |cell: &str, steps: &[Step], to_end: bool| {
            let attached = std::cell::RefCell::new(String::new());
            let seen = (|| -> Result<String> {
                let mut watch = Chat::start(rhizo, &state, &["attach", cell], &attached)?;
                let mut seen = String::new();
                for (act, end) in steps {
                    act()?;
                    seen += &watch.until(end)?;
                }
                if to_end {
                    seen += &watch.finish()?.1;
                }
                Ok(seen)
            })();
            log.borrow_mut()
                .push_str(&attached.borrow().replace("chat| ", "attach| "));
            seen
        };
        let grant_link = || ok(&["grant", "channel", &parent, &child, "--label", "link"]).map(drop);
        attach(&parent, &[(&grant_link, "sent")], false)
            .map_err(|e| fail(&e, "`sent` once the parent's `ping` is on the channel"))?;
        let bundle = files.join("tree.rhz");
        let bundle_path = bundle.to_string_lossy().into_owned();
        refused_with(
            &["save", &parent, &bundle_path, "--tree"],
            &format!("cell {parent} of the subtree is not suspended"),
        )?;
        must(
            !bundle.exists(),
            "a refused `rhizo save --tree` writes no file",
            "no file",
        )?;
        ok(&["suspend", &parent, "--tree"])?;
        let out = ok(&["save", &parent, &bundle_path, "--tree"])?;
        must(
            out.contains(&format!("saved {parent} to {bundle_path} (")),
            "`rhizo save --tree` reports the file",
            &format!("`saved {parent} to {bundle_path} (...)`"),
        )?;
        ok(&["kill", &parent, "--tree"])?;
        for c in [&parent, &child] {
            ok(&["kill", c])?; // forget it
        }
        let rows = |out: String| -> Vec<String> {
            out.lines()
                .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
                .map(String::from)
                .collect()
        };
        let before = rows(ok(&["ps"])?);
        refused_with(&["load", &bundle_path, "--template"], "a subtree's file")?;
        let mut damaged = std::fs::read(&bundle).map_err(|e| e.to_string())?;
        let at = damaged.len() / 2;
        damaged[at] ^= 1;
        let damaged_path = files.join("damaged-tree.rhz");
        std::fs::write(&damaged_path, &damaged).map_err(|e| e.to_string())?;
        refused_with(
            &["load", &damaged_path.to_string_lossy()],
            "checksum mismatch",
        )?;
        must(
            rows(ok(&["ps"])?) == before,
            "a refused bundle loads no cell",
            "the same cells in `rhizo ps` as before",
        )?;
        let out = ok(&["load", &bundle_path])?;
        let loaded: Vec<String> = out
            .split_once(" as running cells [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(ids, _)| ids.split(", ").map(String::from).collect())
            .unwrap_or_default();
        let [p, c] = &loaded[..] else {
            return Err(fail(
                "`rhizo load` of a subtree's file names its two cells",
                "`as running cells [P, C]`",
            ));
        };
        let out = ok(&["ps", "--tree"])?;
        must(
            row(&out, p, 0, &["running"]) && row(&out, c, 2, &["running"]),
            "a loaded subtree keeps the child under its parent",
            &format!("`{p}` running, then `{c}` running two spaces in"),
        )?;
        let out = ok(&["grants"])?;
        let ends_of = |cell: &str| {
            out.lines()
                .filter(|l| {
                    l.contains("/run/rhizo/chan/link") && l.split_whitespace().nth(1) == Some(cell)
                })
                .count()
        };
        must(
            ends_of(p) == 1 && ends_of(c) == 1,
            "each loaded member holds its end of the channel under one grant from the host",
            "one `chan/link` grant held by each",
        )?;
        let go = || -> Result {
            ok(&[
                "grant", "cell", p, "--to", c, "--rights", "observe", "--label", "go",
            ])
            .map(drop)
        };
        // Both ends end once the host revokes the grants on them.
        let revoke = || -> Result {
            let out = ok(&["grants"])?;
            for l in out.lines().filter(|l| l.contains("/run/rhizo/chan/link")) {
                let w: Vec<&str> = l.split_whitespace().collect();
                if w.len() > 1 && (w[1] == p || w[1] == c) {
                    rhizo_run(&["revoke", w[0]])?; // one may have gone with another
                }
            }
            Ok(())
        };
        let out = attach(p, &[(&go, "reply pong"), (&revoke, "then eof")], true).map_err(|e| {
            fail(
                &e,
                "`reply pong` once the loaded child has its `go`, then `then eof`",
            )
        })?;
        must(
            out.contains("reply pong\nthen eof\n") && out.contains(" exited 0"),
            "the loaded parent read the answer over the channel kept in the file",
            "`reply pong`, `then eof` and `exited 0`",
        )?;
        let out = ok(&["attach", c])?;
        must(
            out.contains("got ping\nthen eof\n") && out.contains(" exited 0"),
            "the loaded child read the message queued in the file",
            "`got ping`, `then eof` and `exited 0`",
        )?;
        for cell in [p, c] {
            ok(&["kill", cell])?; // forget it
        }
        let _ = std::fs::remove_file(&bundle);
        let _ = std::fs::remove_file(&damaged_path);
        // The deny floor (spec `networking`, "Host services behind the
        // gateway"): a cell allowed everywhere connects to the host's other
        // service and to the model endpoint, as the guest reaches them; the
        // first is refused, the second carved out, and the refusal is
        // audited.
        let host = crate::hostnet::host_address(vmm);
        let (service, endpoint) = (
            format!("{host}:{service_port}"),
            format!("{host}:{model_port}"),
        );
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "any:0.0.0.0/0:0-65535",
            "--",
            &service,
            &endpoint,
        ])?;
        must(
            out.contains("DC\n") && out.contains(" exited 0"),
            "a cell with egress 0.0.0.0/0 reaches the model endpoint but no other host service",
            "`DC` (denied, then connected) and `exited 0`",
        )?;
        let denied = format!("tcp {service}");
        let deadline = Instant::now() + Duration::from_secs(10);
        let out = loop {
            let out = ok(&["audit", "tail", "--kind", "egress-denied"])?;
            if out.contains(&denied) || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            out.lines()
                .any(|l| l.contains("egress-denied") && l.contains(&denied)),
            "`rhizo audit tail` shows the floor's refusal",
            &format!("an `egress-denied` line with `{denied}`"),
        )?;
        // `--egress model` naming another endpoint, as `rhizo chat --llm`
        // does, opens exactly that one, for that cell: the floor stays
        // shut for another allowed everywhere while it runs, and unchanged.
        let llm = format!("http://{bind}:{service_port}");
        let out = ok(&[
            "run", "reach", "--egress", "model", "--llm", &llm, "--", &service, &endpoint,
        ])?;
        must(
            out.contains("CD\n"),
            "`--egress model --llm` opens its endpoint in the floor, and allows only it",
            "`CD` (connected, then denied by its policy)",
        )?;
        let out = ok(&[
            "run",
            "idle",
            "--detach",
            "--egress",
            "full,model",
            "--llm",
            &llm,
        ])?;
        let holder = started(out);
        let opens = format!("tcp:{host}/32:{service_port} (opens the deny floor)");
        must(
            ok(&["ps", "--tree"])?.contains(&opens),
            "`rhizo ps --tree` shows what a cell opens of the floor",
            &format!("a row with `{opens}`"),
        )?;
        let out = ok(&[
            "run", "reach", "--egress", "full", "--", &service, &endpoint,
        ])?;
        must(
            out.contains("DC\n"),
            "another cell's opening opens nothing for a cell with egress `full`",
            "`DC` (denied by the floor, then connected)",
        )?;
        ok(&["kill", &holder])?;
        let full = started(ok(&["run", "idle", "--detach", "--egress", "full"])?);
        refused(&[
            "run", "idle", "--parent", &full, "--egress", "model", "--llm", &llm,
        ])?;
        ok(&["kill", &full])?;
        let out = ok(&["audit", "tail", "--kind", "floor"])?;
        must(
            !out.contains(&format!("tcp:{host}/32:{service_port}-{service_port}")),
            "an endpoint opened for a cell leaves the VM's floor unchanged",
            "no `floor` line naming it",
        )?;
        // The package proxy (design D5 of `add-cell-modules`): the floor
        // keeps it from every cell but a builder, whose egress is the
        // proxy alone.
        let proxy_at = format!("{host}:{proxy_port}");
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "any:0.0.0.0/0:0-65535",
            "--",
            &proxy_at,
        ])?;
        must(
            out.contains("D\n") && out.contains(" exited 0"),
            "a cell allowed everywhere cannot reach the package proxy",
            "`D` (denied) and `exited 0`",
        )?;
        let out = ok(&[
            "run",
            "reach",
            "--builder",
            "--",
            &proxy_at,
            &endpoint,
            &service,
        ])?;
        must(
            out.contains("CDD\n") && out.contains(" exited 0"),
            "a builder reaches the package proxy and nothing else, the model endpoint neither",
            "`CDD` (connected, then denied twice) and `exited 0`",
        )?;
        refused_with(
            &[
                "run",
                "reach",
                "--builder",
                "--egress",
                "any:0.0.0.0/0:0-65535",
            ],
            "--builder: a builder is a root whose egress is the package proxy alone",
        )?;
        // Budgets v2 (decision 5 of `add-budgets-v2`): a cell run with
        // `--egress full --net-rate` tries the card from its first
        // instruction and reaches it only once its budget is set: the
        // `limits` record comes before the `policy` that opens its egress.
        let id_of = |out: &str| {
            out.split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .filter(|id| id.parse::<u32>().is_ok())
                .map(str::to_string)
                .ok_or_else(|| fail("`rhizo run` names the cell", "`cell N started`"))
        };
        let out = ok(&[
            "run",
            "reach",
            "--egress",
            "full",
            "--net-rate",
            "1M",
            "--net-conns",
            "4",
            "--",
            "until",
            &endpoint,
        ])?;
        must(
            out.contains("C\n") && out.contains(" exited 0"),
            "a cell run with `--egress full --net-rate` reaches the card",
            "`C` (connected, perhaps after `D`) and `exited 0`",
        )?;
        // The budget is there before the first instruction, as the egress
        // is: the record that makes the cell has both, and none follows.
        let trail = ok(&["audit", "tail"])?;
        let id = trail
            .lines()
            .rfind(|l| l.contains(" created ") && l.contains("run reach, "))
            .filter(|l| l.contains("NetBudget { bps: 1048576, conns: 4 }"))
            .filter(|l| l.contains("egress Full"))
            .and_then(|l| l.split_whitespace().skip_while(|&w| w != "cell").nth(1));
        let later = |l: &str| {
            let mut words = l.split_whitespace().skip(2);
            matches!(words.next(), Some("limits" | "policy")) && words.nth(1) == id
        };
        must(
            id.is_some() && !trail.lines().any(later),
            "`rhizo run` gives a cell its budget and its egress as it makes it",
            &format!("one `created` line with both, no `limits` or `policy` line:\n{trail}"),
        )?;
        // One that ends at once is shown as without a budget.
        let out = ok(&["run", "hello", "--net-rate", "1M", "--deadline", "10m"])?;
        must(
            out.contains("hello") && out.contains(" exited 0"),
            "a program that ends at once runs with a budget",
            "`hello` and `exited 0`",
        )?;
        // One that cannot have its budget is not made.
        let line = "run idle --detach --mem 16M --cells 1 --sockets 8 --net-rate 1M";
        let above = id_of(&ok(&line.split(' ').collect::<Vec<_>>())?)?;
        let line = format!(
            "run idle --detach --parent {above} --mem 8M --cells 0 --sockets 4 --net-rate 2M"
        );
        let cells = ok(&["ps"])?.lines().count();
        let (made, out) = rhizo_run(&line.split(' ').collect::<Vec<_>>())?;
        must(
            !made
                && out.contains("does not fit its owner's")
                && ok(&["ps"])?.lines().count() == cells,
            "a run whose budget is refused leaves no cell",
            "why it is refused, and as many cells in `rhizo ps` as before",
        )?;
        ok(&["kill", &above])?;
        // Killed at its deadline, with an `expired` record.
        let out = ok(&[
            "run",
            "idle",
            "--detach",
            "--deadline",
            "1s",
            "--on-deadline",
            "kill",
        ])?;
        let doomed = id_of(&out)?;
        thread::sleep(Duration::from_secs(1));
        let deadline = Instant::now() + Duration::from_secs(10);
        let killed = |out: &str| {
            out.lines().any(|l| {
                l.split_whitespace().next() == Some(doomed.as_str()) && l.contains("killed")
            })
        };
        let out = loop {
            let out = ok(&["ps"])?;
            if killed(&out) || Instant::now() > deadline {
                break out;
            }
            thread::sleep(Duration::from_millis(100));
        };
        must(
            killed(&out),
            "a cell run with `--deadline 1s --on-deadline kill` is killed at its deadline",
            &format!("a `killed` line for cell {doomed}"),
        )?;
        let out = ok(&["audit", "tail", "--kind", "expired"])?;
        must(
            out.lines()
                .any(|l| l.contains("expired") && l.contains(&format!("kill cell {doomed},"))),
            "`rhizo audit tail` shows the expiry",
            &format!("an `expired` line with `kill cell {doomed},`"),
        )?;
        chat::no_room_for_bun(&state, &rhizo_run)
            .map_err(|e| fail(&e, "`--tools bun` says that the VM is too small"))?;
        // A chat without tools needs no CPython; without CPython it is the
        // one a chat gets (change `add-chat-tools`).
        let llm = format!("http://{bind}:{}", crate::hostnet::llm_server(bind, 0)?);
        // A log of its own: the turns of the one below are counted.
        let bare = std::cell::RefCell::default();
        let done = chat::without_tools(rhizo, &state, &llm, &bare, &ok);
        done.map_err(|e| fail(&format!("{e}\n{}", bare.borrow()), "a chat without tools"))?;
        let cells = |listed: String| -> Vec<String> {
            let running = listed.lines().filter(|l| l.contains(" running "));
            running
                .filter_map(|l| l.split(' ').next())
                .map(String::from)
                .collect()
        };
        let before = cells(ok(&["ps"])?);
        web::a_page_without_tools(rhizo, &state, &llm)
            .map_err(|e| fail(&e, "a page without tools"))?;
        web::words_come_as_they_are_sent(rhizo, &state, &llm)
            .and_then(|()| chat::words_come_as_they_are_sent(rhizo, &state, &llm))
            .map_err(|e| fail(&e, "the first words before the last is sent"))?;
        web::two_models_at_once(rhizo, &state, &llm, &|| ok(&["ps"]), &|| {
            ok(&["audit", "tail"])
        })
        .map_err(|e| fail(&e, "a model for each task, and another in its place"))?;
        web::a_page_stops_an_answer(rhizo, &state, &llm, &|| ok(&["ps"]))
            .map_err(|e| fail(&e, "an answer that is stopped"))?;
        for cell in cells(ok(&["ps"])?) {
            if !before.contains(&cell) {
                ok(&["kill", &cell])?;
            }
        }
        web::a_page_tries_ideas(rhizo, &state, &llm, &ok)
            .map_err(|e| fail(&e, "several ideas at once"))?;
        web::a_copy_waits_for_no_files(rhizo, &state, &ok)
            .map_err(|e| fail(&e, "a copy of a cell with many files"))?;
        web::a_page_makes_a_cell(rhizo, &state, &llm)
            .map_err(|e| fail(&e, "a cell made on the page"))?;
        sheets::written(&files, &llm, &ok, &rhizo_run)
            .map_err(|e| fail(&e, "a program written and checked by agents"))?;
        web::a_page_has_a_cell_designed(rhizo, &state, &llm, &ok)
            .map_err(|e| fail(&e, "a cell designed on the page"))?;
        web::a_page_has_a_program_written(rhizo, &state, &llm)
            .map_err(|e| fail(&e, "a program written for a cell of the page"))?;
        web::a_page_has_a_group(rhizo, &state, &llm, &rhizo_run)
            .map_err(|e| fail(&e, "a group on the page"))?;
        web::a_page_makes_an_agent(rhizo, &state, &llm, &rhizo_run)
            .map_err(|e| fail(&e, "an agent made on the page"))?;
        web::a_page_suspends_what_nobody_uses(rhizo, &state, &llm)
            .map_err(|e| fail(&e, "a cell that nobody uses"))?;
        web::a_page_in_a_full_vm(rhizo, &state, &llm, &ok)
            .map_err(|e| fail(&e, "a page in a full VM"))?;
        // The agent, against the host's fake model.
        if crate::cpython::root().join("usr/bin/python3").exists() {
            let port = crate::hostnet::llm_server(bind, 0)?;
            let llm = format!("http://{bind}:{port}");
            let out = ok(&[
                "run",
                "python",
                "--file",
                "/app/answer.py=import os, time; print(6 * 7, os.environ['WHO'], int(time.time()))",
                "--env",
                "WHO=cell",
                "--",
                "/app/answer.py",
            ])?;
            must(
                out.contains("42 cell") && out.contains(" exited 0"),
                "`rhizo run python` runs a file it was given, with its environment",
                "`42 cell` and `exited 0`",
            )?;
            let told = (out.split("42 cell ").nth(1))
                .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok());
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            must(
                told.is_some_and(|t| now.abs_diff(t) < 60),
                "a cell knows the time (change `tell-the-time`)",
                &format!("within a minute of {now}"),
            )?;
            // A builder (design D5 of `add-cell-modules`) installs the
            // wheel its lockfile pins from the package proxy, prints the
            // digest of what it installed and is frozen into a template.
            let url = format!("http://{proxy_at}/{token}/simple/");
            let lock_file = format!("/build/lock.txt={lock}");
            let build = [
                "run",
                "python",
                "--builder",
                "--file",
                &lock_file,
                "--",
                "/app/rhizo_build.py",
                &url,
            ];
            let mut words = build.to_vec();
            words.insert(3, "--detach");
            let builder = ok(&words)?
                .split("cell ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo run --detach` names the cell", "`cell N started`"))?;
            let attached = std::cell::RefCell::new(String::new());
            let built = Chat::start(rhizo, &state, &["attach", &builder], &attached)
                .and_then(|mut a| a.until("ready"));
            // Not the chat's lines, which the transcript checks below read.
            log.borrow_mut()
                .push_str(&attached.take().replace("chat| ", "attach| "));
            let built = built.map_err(|e| fail(&e, "`ready`"))?;
            must(
                built.contains(&format!("installed {wheel_name}"))
                    && built.lines().any(|l| {
                        l.strip_prefix("tree ").is_some_and(|d| {
                            d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    }),
                "a builder installs the pinned wheel from the package proxy and prints its tree's digest",
                &format!("`installed {wheel_name}`, then `tree <64 hex digits>`"),
            )?;
            let tree = built.lines().find(|l| l.starts_with("tree "));
            written_wheels(rhizo, &state, &ok, (&lock, &demo_wheel), tree)
                .map_err(|e| fail(&e, "a module's tree made from wheels the host writes"))?;
            ok(&["freeze", &builder])?;
            let out = ok(&["ps"])?;
            must(
                out.lines().any(|l| {
                    l.split_whitespace().next() == Some(builder.as_str()) && l.contains("template")
                }),
                "a frozen builder is a template",
                "a line `N template ...`",
            )?;
            // What a module held before it held wheels.
            let frozen = files.join("frozen.rhz");
            ok(&["save", &builder, &frozen.to_string_lossy()])?;
            // Nor is it a module: as a `rhizo` killed before it loads the
            // module leaves it.
            left_behind(&builder, "template", &ok)
                .map_err(|e| fail(&e, "a cell left behind is listed and ends"))?;
            // The builder checks every wheel against its lockfile itself:
            // a cached file that changed fails the build.
            std::fs::write(&cached, b"not the pinned wheel")
                .map_err(|e| format!("cannot write {}: {e}", cached.display()))?;
            let (_, out) = rhizo_run(&build)?;
            must(
                out.contains("FAIL rhizo-demo: hash mismatch") && out.contains(" exited 1"),
                "a builder refuses a wheel whose hash its lockfile does not pin",
                "`FAIL rhizo-demo: hash mismatch` and `exited 1`",
            )?;
            // `rhizo module build` (task 3.2): the proxy it runs takes the
            // port `up --index` named, so the standalone one ends first,
            // and serves its own cache, in the VM's state.
            end_proxy()?;
            let module_cache = state.join("proxy/cache/sha256");
            std::fs::create_dir_all(&module_cache)
                .and_then(|()| std::fs::write(module_cache.join(&wheel_sha), &demo_wheel))
                .and_then(|()| {
                    std::fs::write(
                        module_cache.join(&wheel_sha).with_extension("name"),
                        wheel_name,
                    )
                })
                .map_err(|e| format!("cannot seed {}: {e}", module_cache.display()))?;
            let lock_arg = lock_path.to_string_lossy().into_owned();
            let out_arg = files.to_string_lossy().into_owned();
            let out = ok(&[
                "module",
                "build",
                &lock_arg,
                "--name",
                "demo",
                "--version",
                "1.0",
                "--twice",
                "--import",
                "rhizo_demo",
                "--out",
                &out_arg,
                "--offline",
            ])?;
            // `[rhizo] builder N: cell ID, tree DIGEST`
            let built: Vec<(&str, &str)> = out
                .lines()
                .filter_map(|l| l.strip_prefix("[rhizo] builder ")?.split_once(": cell "))
                .filter_map(|(_, rest)| rest.split_once(", tree "))
                .collect();
            must(
                built.len() == 2
                    && built[0].1 == built[1].1
                    && !out
                        .lines()
                        .any(|l| l.starts_with("[builder") && l.ends_with(" warm"))
                    && out.lines().any(|l| l == "[load] warm")
                    && out.contains("2 builds equal"),
                "`rhizo module build --twice` builds the lockfile twice into equal trees, \
                 and imports its packages in no builder",
                "two `builder N: cell ID, tree D` lines with one digest, `warm` from the load \
                 alone, and `2 builds equal`",
            )?;
            let audit = ok(&["audit", "tail"])?;
            must(
                audit.contains("\"files_confined\":true"),
                "`rhizo module build` keeps its package proxy from the operator's files",
                "a `proxy-build` line with `\"files_confined\":true`",
            )?;
            let module = files.join("demo-1.0.rzmod");
            let out = ok(&["ps"])?;
            must(
                built.iter().all(|(id, _)| {
                    out.lines()
                        .filter(|l| l.split_whitespace().next() == Some(*id))
                        .all(|l| l.contains("killed"))
                }),
                "`rhizo module build` leaves no builder",
                "each builder killed or gone in `rhizo ps`",
            )?;
            // Interrupted, it ends its builder too, whose server would wait
            // for a parent for ever.
            let cut = std::cell::RefCell::new(String::new());
            let mut build = Chat::start(
                rhizo,
                &state,
                &[
                    "module",
                    "build",
                    &lock_arg,
                    "--name",
                    "cut",
                    "--version",
                    "1.0",
                    "--out",
                    &out_arg,
                    "--offline",
                ],
                &cut,
            )?;
            build.until("[builder 1] ready")?;
            // SAFETY: the child is not waited for yet, so its number is its
            // own.
            unsafe { libc::kill(build.child.id() as i32, libc::SIGTERM) };
            let status = build.child.wait().map_err(|e| e.to_string())?;
            drop(build);
            log.borrow_mut()
                .push_str(&cut.take().replace("chat| ", "build| "));
            let out = ok(&["ps"])?;
            must(
                status.code() == Some(128 + libc::SIGTERM)
                    && out
                        .lines()
                        .rfind(|l| l.contains("cpython"))
                        .is_some_and(|l| l.contains("killed")),
                "an interrupted `rhizo module build` leaves no builder",
                "status 143, and the last cell killed in `rhizo ps`",
            )?;
            // What a package's import may do to its build, in the load that
            // tries the module: one that changes its own file, its size the
            // same, is found out from the files themselves, and one that
            // ends its cell ends the build. Nor may a file's name write the
            // lines the host waits for (change `warm-up-at-load`,
            // design D2): the compiler warns of that file. None writes a
            // module nor leaves a builder.
            let forged = format!("odd\nready\nwarm\ntree {}\n.py", "ab".repeat(32));
            for (name, source, other, why) in [
                (
                    "sneaky",
                    "ANSWER = 42\nwith open(__file__, 'r+b') as f:\n    f.write(b'ANSWER = 41')\n",
                    "other.py",
                    "its warm-up changed files: \
                     /usr/lib/python3.13/site-packages/rhizo_sneaky/__init__.py",
                ),
                (
                    "ending",
                    "import os\nos._exit(7)\n",
                    "other.py",
                    "ended before `warm`",
                ),
                (
                    "forged",
                    "",
                    &forged,
                    "ended before `ready`: FAIL odd\\nready\\nwarm\\ntree",
                ),
            ] {
                let wheel = crate::hostnet::wheel(&[
                    (&format!("rhizo_{name}/__init__.py"), source.as_bytes()),
                    (other, b"ODD = '\\d'\n"),
                    (
                        &format!("rhizo_{name}-1.0.dist-info/METADATA"),
                        format!("Name: rhizo-{name}\nVersion: 1.0\n").as_bytes(),
                    ),
                ]);
                let its_lock = pinned_wheel(&module_cache, &files, name, &wheel)?;
                refused_with(
                    &[
                        "module",
                        "build",
                        &its_lock.to_string_lossy(),
                        "--name",
                        name,
                        "--version",
                        "1.0",
                        "--import",
                        &format!("rhizo_{name}"),
                        "--out",
                        &out_arg,
                        "--offline",
                    ],
                    why,
                )?;
                let out = ok(&["ps"])?;
                must(
                    !files.join(format!("{name}-1.0.rzmod")).exists()
                        && out
                            .lines()
                            .rfind(|l| l.contains("cpython"))
                            .is_none_or(|l| l.contains("killed") || l.contains("exited")),
                    "a build given up in its warm-up writes no module and leaves no builder",
                    &format!("no `{name}-1.0.rzmod`, and the last cell ended in `rhizo ps`"),
                )?;
            }
            // Built without `--import`, the first one runs nothing and is
            // written.
            let sneaky = files.join("sneaky.txt");
            let out = ok(&[
                "module",
                "build",
                &sneaky.to_string_lossy(),
                "--name",
                "sneaky",
                "--version",
                "1.0",
                "--out",
                &out_arg,
                "--offline",
            ])?;
            must(
                out.contains("built ") && files.join("sneaky-1.0.rzmod").exists(),
                "a package that changes its files when imported builds if nothing imports it",
                "`built .../sneaky-1.0.rzmod`",
            )?;
            older_module(&module, &frozen, &files, &ok, &refused_with)
                .map_err(|e| fail(&e, "a module built before is reviewed and loads"))?;
            let refused = |words: &[&str]| match rhizo_run(words)? {
                (false, out) => Ok(out),
                (true, _) => Err(format!("`rhizo {}` succeeded", words.join(" "))),
            };
            failing_loads(&module_cache, &files, (rhizo, &state), &ok, &refused)
                .map_err(|e| fail(&e, "a load that fails leaves nothing"))?;
            ok(&["module", "load", &module.to_string_lossy(), "--unsigned"])?;
            let out = ok(&["module", "list"])?;
            must(
                out.lines()
                    .any(|l| l.starts_with("demo 1.0 ") && l.contains("(memory made here)")),
                "the built module loads into the module table",
                "a `demo 1.0` row with `(memory made here)` in `rhizo module list`",
            )?;
            const MIN_LIMITS: &[u8] = b"\n[min_limits]\n";
            // An agent that asks for no limits gets an answer from it, and
            // the reason from the same module without least limits (change
            // `built-modules-answer`).
            let mut bare = std::fs::read(&module).map_err(|e| e.to_string())?;
            let start = bare
                .windows(MIN_LIMITS.len())
                .rposition(|w| w == MIN_LIMITS)
                .ok_or("the built manifest has no least limits")?;
            let len = &bare[bare.len() - 4..];
            let len = u32::from_le_bytes(len.try_into().expect("four bytes")) as usize;
            let text = bare.len() - 4 - len;
            let top = String::from_utf8_lossy(&bare[text..start])
                .replace("name = \"demo\"", "name = \"bare\"");
            bare.truncate(text);
            bare.extend_from_slice(top.as_bytes());
            bare.extend_from_slice(&(top.len() as u32).to_le_bytes());
            let bare_path = files.join("bare-1.0.rzmod");
            std::fs::write(&bare_path, &bare).map_err(|e| e.to_string())?;
            ok(&["module", "load", &bare_path.to_string_lossy(), "--unsigned"])?;
            let _ = std::fs::remove_file(&bare_path);
            let policy = files.join("built.toml");
            std::fs::write(
                &policy,
                "[budget]\nchildren = 1\nmemory = \"32M\"\nsockets = 4\n\n\
                 [[allow]]\nmodule = \"demo\"\nunsigned = true\n\n\
                 [[allow]]\nmodule = \"bare\"\nunsigned = true\n",
            )
            .map_err(|e| e.to_string())?;
            let out = ok(&[
                "run",
                "python",
                "--file",
                "/app/agent.py=import rhizo_module\n\
                 for lack in {}, {'memory': 1 << 24}, {'memory': 1 << 24, 'cpu': 9}:\n    \
                     try: rhizo_module.add('bare', 'bare', **lack)\n    \
                     except OSError as e: print('bare', e)\n\
                 demo = rhizo_module.add('demo', 'demo')\n\
                 print('demo', demo.eval('import rhizo_demo; rhizo_demo.ANSWER'))\n",
                "--modules",
                &policy.to_string_lossy(),
                "--mem",
                "64M",
                "--sockets",
                "8",
                "--cells",
                "1",
                "--",
                "/app/agent.py",
            ])?;
            must(
                ["`memory`", "`cpu`", "`sockets`"].iter().all(|lack| {
                    out.lines()
                        .any(|l| l.starts_with("bare ") && l.contains(&format!("needs {lack}")))
                }) && out.lines().any(|l| l.starts_with("demo 4")),
                "a built module answers an agent that asks for no limits, and one without \
                 least limits is refused with what is missing",
                "`bare ... needs` `memory`, `cpu` and `sockets`, then `demo 4...`",
            )?;
            ok(&["module", "unload", "bare@1.0"])?;
            ok(&["module", "unload", "demo@1.0"])?;
            // `rhizo module review` and `approve` (task 3.2): what the
            // operator sees, read from the module's own files, then the
            // operator's module key signs it into the catalogue.
            let module_arg = module.to_string_lossy().into_owned();
            let out = ok(&["module", "review", &module_arg])?;
            must(
                out.contains("module demo 1.0 (")
                    && out.contains("contents = \"wheels\"")
                    && out.contains("egress requested: none")
                    && out.contains(&format!("--hash=sha256:{wheel_sha}"))
                    && out.contains("wheels (1):")
                    && out.contains(&format!("  sha256:{wheel_sha}\n")),
                "`rhizo module review` shows the manifest, the lockfile and the wheels",
                "`module demo 1.0 (`, `contents = \"wheels\"`, `egress requested: none`, the \
                 pinned hash and the wheel's",
            )?;
            let shown = ok(&["module", "review", &module_arg, "--files"])?;
            must(
                shown.starts_with(&out)
                    && shown.contains("installed (")
                    && shown.contains("/site-packages/rhizo_demo/__init__.py"),
                "`rhizo module review --files` lists the installed files after the same review",
                "the same review, then `installed (N files):` and those of `rhizo_demo`",
            )?;
            refused_with(
                &[
                    "module",
                    "review",
                    &module_arg,
                    "--files",
                    "--deadline",
                    "1ms",
                ],
                "not done in 1ms (`--deadline` gives it more)",
            )?;
            let pass = "control step passphrase\n";
            let (made, out) = rhizo_with(
                &["keys", "generate", "--purpose", "modules"],
                &pass.repeat(2),
            )?;
            must(
                made && out.contains("generated modules key "),
                "`rhizo keys generate --purpose modules` makes the operator's module key",
                "`generated modules key ID`",
            )?;
            let (approved, out) = rhizo_with(&["module", "approve", &module_arg], pass)?;
            must(
                approved && out.contains("approved demo 1.0: signed with key "),
                "`rhizo module approve` signs the module into the catalogue",
                "`approved demo 1.0: signed with key ID into ...`",
            )?;
            let signed = files.join("catalogue/demo-1.0.rzmod");
            let same = std::fs::read(&signed).ok() == std::fs::read(&module).ok();
            let out = ok(&["module", "load", &signed.to_string_lossy()])?;
            must(
                same && out.contains("loaded module demo 1.0 as template"),
                "the approved module loads from the catalogue with its signature",
                "the built file's bytes in the catalogue, and `loaded module demo 1.0 as template N`",
            )?;
            ok(&["module", "unload", "demo@1.0"])?;
            let out = ok(&["audit", "tail"])?;
            must(
                out.lines()
                    .any(|l| l.contains("host module-approved") && l.contains("\"demo\"")),
                "`rhizo module approve` is an audit record",
                "a `host module-approved` line naming `demo`",
            )?;
            let turns = expected::AGENT_TURNS.to_string();
            let out = ok(&[
                "run",
                "python-agent",
                "--llm",
                &llm,
                "--model",
                "fake",
                "--turns",
                &turns,
                "--transcript",
            ])?;
            let transcript: String = out
                .lines()
                .filter(|l| !l.starts_with("[rhizo]") && !l.starts_with("rhizo-demo"))
                .map(|l| format!("{l}\n"))
                .collect();
            must(
                transcript == expected::AGENT_GATE_TRANSCRIPT,
                "the agent through the control plane prints the recorded transcript",
                expected::AGENT_GATE_TRANSCRIPT,
            )?;
            must(
                out.matches("[rhizo] suspended between turns").count() == expected::AGENT_TURNS
                    && out.contains("[rhizo] forked the agent")
                    && out.contains("rhizo-demo done"),
                "the agent is suspended after every turn and forked at its decision point",
                "one `suspended between turns` per turn, `forked the agent`, `rhizo-demo done`",
            )?;
            chat::others_paths_say_nothing(&state, crate::hostnet::host_address(vmm), &ok)
                .map_err(|e| fail(&e, "one answer to every path that is not the cell's"))?;
            // A conversation through `rhizo chat`, typed through a pipe.
            // In a VM as `rhizo up` leaves it: `/fork 2` needs 128 MiB that
            // nothing holds, and a default VM has little more, less still
            // after the thousands of cells above.
            ok(&["down"])?;
            up()?;
            let chat = |words: &[&str]| {
                Chat::start(rhizo, &state, words, &log).map_err(|e| fail(&e, "a chat"))
            };
            let step = |chat: &mut Chat, line: &str, end: &str| {
                chat.send(line, end).map_err(|e| fail(&e, end))
            };
            let mut first = chat(&["chat", "--llm", &llm, "--model", "fake"])?;
            let started = first
                .until("[rhizo] ready")
                .map_err(|e| fail(&e, "ready"))?;
            let parent = started
                .split_once("[rhizo] chat cell ")
                .and_then(|(_, rest)| rest.split_once(':'))
                .map(|(id, _)| id.to_string())
                .ok_or_else(|| fail("`rhizo chat` names its cell", "`chat cell N:`"))?;
            // The static agent by default (design D6 of `add-cell-modules`),
            // which adds module `python`, loaded by `rhizo chat`, at its
            // first snippet only.
            must(
                started.contains(": the static agent, model")
                    && started.contains("[rhizo] loaded module python 3.13 (unsigned)"),
                "`rhizo chat` starts the static agent and loads module `python` for it",
                "`loaded module python 3.13 (unsigned)` and `chat cell N: the static agent`",
            )?;
            let mut added = Vec::new();
            for message in &expected::CHAT_MESSAGES[..2] {
                step(&mut first, message, "[rhizo] model ")?;
                let out = ok(&["module", "list"])?;
                added.push(
                    out.lines()
                        .find(|l| l.starts_with("python 3.13 "))
                        .and_then(|l| l.split_once("children ["))
                        .map(|(_, children)| children.to_string()),
                );
            }
            must(
                added[0]
                    .as_ref()
                    .is_some_and(|c| !c.starts_with(']') && !c.contains(','))
                    && added[0] == added[1],
                "the static agent adds module `python` at its first snippet, and only then",
                "one child of module `python` after the first message, the same after the second",
            )?;
            let forked = step(&mut first, "/fork 2", "[rhizo] forked")?;
            let children: Vec<String> = forked
                .split_once("into [")
                .and_then(|(_, rest)| rest.split_once(']'))
                .map(|(ids, _)| ids.split(", ").map(String::from).collect())
                .unwrap_or_default();
            must(
                children.len() == 2,
                "`/fork 2` makes two branches",
                "`forked cell N into [A, B]`",
            )?;
            // More than the VM has: the conversation goes on, as the steps
            // below show.
            let said = first.send("/fork 8", "[rhizo] forked");
            must(
                said.as_ref().is_err_and(|e| {
                    e.contains("8 children need 512 MiB, 64 each, and ")
                        && e.contains(" are left: make fewer branches")
                        && e.contains("`rhizo up --memory`")
                }),
                &format!("a `/fork` that does not fit says what it needs (it said: {said:?})"),
                "`8 children need 512 MiB, 64 each, and N are left: make fewer branches, ...`",
            )?;
            let listed = step(&mut first, "/branches", "[rhizo] 3 branches")?;
            must(
                listed.matches(" running").count() == 3,
                "`/branches` lists the conversation and its two branches, running",
                "three `running` branches",
            )?;
            let branch = &children[0];
            step(
                &mut first,
                &format!("/switch {branch}"),
                "[rhizo] now talking",
            )?;
            step(&mut first, expected::CHAT_MESSAGES[2], "[rhizo] model ")?;
            step(&mut first, "/suspend", "[rhizo] suspended cell")?;
            must(
                first.finish().map_err(|e| fail(&e, "an exit"))?.0,
                "`/suspend` leaves the chat",
                "`rhizo chat` exits with 0",
            )?;
            let mut again = chat(&["chat", branch])?;
            let resumed = again
                .until("[rhizo] talking to cell")
                .map_err(|e| fail(&e, "talking"))?;
            must(
                resumed.contains("resumed in"),
                "`rhizo chat N` resumes a suspended branch",
                "`talking to cell N, resumed in ...`",
            )?;
            step(&mut again, expected::CHAT_MESSAGES[3], "[rhizo] model ")?;
            // Two lines typed at once: the second waits for the first's
            // turn, and the chat says so (change `fix-chat-tools`).
            let both = expected::CHAT_MESSAGES[4..].join("\n");
            let first_turn = step(&mut again, &both, "[rhizo] model ")?;
            let second_turn = again
                .until("[rhizo] model ")
                .map_err(|e| fail(&e, "[rhizo] model "))?;
            let typed = first_turn + &second_turn;
            must(
                typed.matches("[rhizo] queued for the next turn").count() == 1,
                "a line typed while a turn runs is queued, and the chat says so once",
                "one `[rhizo] queued for the next turn`",
            )?;
            must(
                typed.contains("  [tool] ->\n      12.0\n"),
                "a snippet ending in an expression returns its value to the model",
                "the tool result `12.0`",
            )?;
            let (exited, rest) = again.finish().map_err(|e| fail(&e, "an exit"))?;
            must(
                exited && rest.contains(&format!("[rhizo] cell {branch} exited 0")),
                "the end of the chat's input ends the agent",
                "`cell N exited 0`",
            )?;
            let transcript: String = log
                .borrow()
                .lines()
                .filter(|l| l.starts_with("chat| "))
                .map(|l| &l[6..])
                .filter(|l| !l.starts_with("[rhizo]") && !l.starts_with("> /"))
                .map(|l| format!("{l}\n"))
                .collect();
            // The static agent shows the words around a call that is written
            // in them, as they came before it was one (design D2 of
            // `stream-answers`); `agent_chat.py`, whose transcript it is, does
            // not.
            let call = "  [tool] run_python\n      6 * 7\n";
            let text = r#"Sure {"name": "run_python", "arguments": {"code": "6 * 7"}}"#;
            let recorded = expected::CHAT_TRANSCRIPT.replace(call, &format!("{text}\n{call}"));
            must(
                transcript == recorded,
                "the chat prints the recorded transcript",
                &recorded,
            )?;
            must(
                log.borrow().matches("chat| [rhizo] model ").count()
                    == expected::CHAT_MESSAGES.len(),
                "every turn prints the model's time apart from Rhizo's",
                "one `[rhizo] model ..., rhizo ...` line per message",
            )?;
            for other in children[1..].iter().chain([&parent]) {
                ok(&["kill", other])?;
            }
            chat::as_many_steps_as_told(rhizo, &state, &llm, &log, &ok)
                .map_err(|e| fail(&e, "`--steps 8` gives 6 calls, a review and an answer"))?;
            let cells = web::a_page_talks_to_an_agent(rhizo, &state, &llm, &|| ok(&["ps"]))
                .map_err(|e| fail(&e, "a conversation through `rhizo web`"))?;
            for cell in &cells {
                ok(&["kill", cell])?;
            }
            // Snapshots as files (spec `snapshots`, change
            // `snapshots-on-disk`): a conversation frozen into a template
            // and another suspended, each after one turn, saved, then
            // loaded into a fresh VM, where two cells of the template and
            // the resumed cell each answer a turn right.
            let template_file = files.join("agent-template.rhz");
            let cell_file = files.join("agent-cell.rhz");
            let path = |p: &Path| p.to_string_lossy().into_owned();
            // The CPython agent: a loaded file holds no module policy
            // (design D7 of `add-cell-modules`), which the static agent
            // needs for its snippets.
            let one_turn = || -> Result<String> {
                let mut c = chat(&[
                    "chat", "--llm", &llm, "--model", "fake", "--agent", "python",
                ])?;
                let started = c.until("[rhizo] ready").map_err(|e| fail(&e, "ready"))?;
                let id = started
                    .split_once("[rhizo] chat cell ")
                    .and_then(|(_, rest)| rest.split_once(':'))
                    .map(|(id, _)| id.to_string())
                    .ok_or_else(|| fail("`rhizo chat` names its cell", "`chat cell N:`"))?;
                let turn = step(&mut c, expected::CHAT_MESSAGES[0], "[rhizo] model ")?;
                must(
                    answers_right(&turn),
                    "the agent answers before it is saved",
                    "the sum its snippet printed",
                )?;
                step(&mut c, "/suspend", "[rhizo] suspended cell")?;
                c.finish().map_err(|e| fail(&e, "an exit"))?;
                Ok(id)
            };
            let template = one_turn()?;
            ok(&["resume", &template])?;
            ok(&["freeze", &template])?;
            let out = ok(&["ps"])?;
            must(
                line_of(&out, &template, "template"),
                "`rhizo ps` lists the frozen cell as a template",
                "a line `N template ...`",
            )?;
            let out = ok(&["save", &template, &path(&template_file)])?;
            must(
                out.contains(&format!("saved {template} to ")) && out.contains("MiB/s"),
                "`rhizo save` reports the file, its size and its rate",
                "`saved N to FILE (... MiB) in ... (round trip ..., ... MiB/s)`",
            )?;
            let suspended = one_turn()?;
            ok(&["save", &suspended, &path(&cell_file)])?;
            refused(&["save", "99999", &path(&cell_file)])?;
            ok(&["down"])?;
            up()?;
            let template_path = path(&template_file);
            // A loaded file holds no authority (spec `snapshots`): the host
            // gives it its egress, which opens the model gate for it.
            let model_egress = ["--egress", "model", "--llm", "gate"];
            let mut words = vec!["load", &template_path, "--template"];
            words.extend(model_egress);
            let out = ok(&words)?;
            let loaded = out
                .split_once(" as template ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| {
                    fail(
                        "`rhizo load --template` names the template",
                        "`as template N`",
                    )
                })?;
            let out = ok(&["fork", &loaded, "2"])?;
            let copies: Vec<String> = out
                .split(['[', ']'])
                .nth(1)
                .unwrap_or_default()
                .split(", ")
                .filter(|c| !c.is_empty())
                .map(String::from)
                .collect();
            must(
                copies.len() == 2,
                "`rhizo fork` makes two cells of a loaded template",
                "`forked N into [A, B]`",
            )?;
            let answer = |id: &str, then: &str| -> Result {
                let mut c = chat(&["chat", id])?;
                let said = c
                    .until("[rhizo] talking to cell")
                    .map_err(|e| fail(&e, "talking"))?;
                must(
                    said.contains(then),
                    &format!("`rhizo chat {id}` talks to the loaded cell"),
                    then,
                )?;
                let turn = step(&mut c, expected::CHAT_MESSAGES[1], "[rhizo] model ")?;
                must(
                    answers_right(&turn),
                    &format!("cell {id}, loaded after a reboot, answers right"),
                    "the sum its snippet printed",
                )?;
                c.finish().map_err(|e| fail(&e, "an exit"))?;
                Ok(())
            };
            for copy in &copies {
                answer(copy, "")?;
            }
            let cell_path = path(&cell_file);
            let mut words = vec!["load", cell_path.as_str()];
            words.extend(model_egress);
            let out = ok(&words)?;
            let resumed = out
                .split_once(" as suspended cell ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(String::from)
                .ok_or_else(|| fail("`rhizo load` names the cell", "`as suspended cell N`"))?;
            answer(&resumed, "resumed in")?;
            // Damaged, cut and foreign files are refused, with the reason.
            let bytes = std::fs::read(&cell_file).map_err(|e| e.to_string())?;
            let mut damaged = bytes.clone();
            damaged[bytes.len() / 2] ^= 0x40;
            let mut foreign = bytes.clone();
            let other: u16 = match arch::current() {
                arch::Arch::X86_64 => 183,
                arch::Arch::Aarch64 => 62,
            };
            foreign[12..14].copy_from_slice(&other.to_le_bytes());
            // The header alone changed: damaged, whatever it says.
            let header = foreign.clone();
            let end = foreign.len() - 4;
            let sum = crc32c(&foreign[..end]);
            foreign[end..].copy_from_slice(&sum.to_le_bytes());
            let before = ok(&["ps"])?.lines().count();
            for (name, contents, reason) in [
                ("damaged", damaged, "checksum mismatch"),
                (
                    "cut",
                    bytes[..bytes.len() / 2].to_vec(),
                    "checksum mismatch",
                ),
                ("damaged header", header, "checksum mismatch"),
                ("foreign", foreign, "taken on "),
            ] {
                let file = files.join(format!("{name}.rhz"));
                std::fs::write(&file, contents).map_err(|e| e.to_string())?;
                let (loaded, said) = rhizo_run(&["load", &path(&file)])?;
                must(
                    !loaded && said.contains(reason),
                    &format!("a {name} file is refused with the reason"),
                    reason,
                )?;
            }
            must(
                ok(&["ps"])?.lines().count() == before,
                "a refused file loads no cell",
                "as many cells in `rhizo ps` as before",
            )?;
            ok(&["kill", &loaded])?;
        } else {
            report::text("[xtask] control: CPython not built, the agent part did not run");
        }
        let restart = Restart {
            ok: &ok,
            must: &must,
            refused: &refused,
            started: &started,
            up: &up,
            attach_until: &attach_until,
            files: &files,
        };
        if ok(&["accel", "ls"])?.contains("`fake`") {
            sessions_across_restart(&restart)?;
            restarted.set(true);
        }
        diff_saves(&restart)?;
        let scope = |cell: &str| {
            let cell = cell.parse().map_err(|_| format!("no cell `{cell}`"))?;
            Scope::start(rhizo, &state, cell)
        };
        watches_end(&restart, &socket_in(&state), &scope)?;
        let out = ok(&["stats"])?;
        must(
            out.contains("memory:") && out.contains("MiB free"),
            "`rhizo stats` reports memory",
            "`memory: ... MiB free for cells of ... MiB`",
        )
    };
    let result = scenario();
    let down = ok(&["down"]);
    let ended = end_proxy();
    result.and(down.map(|_| ())).and(ended)?;
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    // The VM the sessions were loaded into prefilled nothing again.
    must(
        !restarted.get() || prefilled_again(&console) == Some(0),
        "a model session saved and loaded into another VM resumes without prefill \
         (`accel.resume_prefill_tokens` is 0)",
        "`accel: 0 tokens prefilled again` in `console.log`",
    )?;
    let stack = stack_used(&console);
    report::text(&format!("[xtask] control: kernel stack {stack:?}"));
    must(
        stack.is_some_and(|(used, size)| size - used >= STACK_MARGIN),
        &format!("the control kernel's stack keeps {STACK_MARGIN} bytes unused"),
        &format!("`kernel stack: N of M bytes used` with M - N >= {STACK_MARGIN} in `console.log`"),
    )?;
    // Agents from before find their model again: the gate comes back with a
    // VM nobody talks in yet (design D1 of `add-web-models`).
    up_with(&[])?;
    let started = server_starts(&state);
    ok(&["down"])?;
    must(
        started.as_deref() == Ok("1 listeners, 2 children, nothing built"),
        &format!(
            "after conversations `rhizo up` starts its VMM and the model gate (it started: {started:?})"
        ),
        "1 listeners, 2 children, nothing built",
    )?;
    // Cells that print and an audit log stuck, and what is left for the
    // operator (issue #669).
    up_with(&[])?;
    report::text(&format!(
        "[xtask] control: `list` with nothing printed: {:?}",
        list_time(&state)?
    ));
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    let over_vsock = console.contains("[rhizo] control frames over vsock");
    operator_keeps_the_way(&state, over_vsock, &must, &ok)?;
    ok(&["down"])?;
    match std::env::var_os("RHIZO_DOCKER") {
        Some(file) => {
            // More than the default VM has.
            up_with(&["--memory", "512"])?;
            images::docker(Path::new(&file), &rhizo_run)
                .map_err(|e| fail(&e, "42 from an image that `docker save` wrote"))?;
            ok(&["down"])?;
        }
        None => report::text("[xtask] no image from Docker (RHIZO_DOCKER unset): skipped"),
    }
    match crate::bun_unavailable_reason() {
        None => {
            up_with(&["--memory", "1536"])?;
            let llm = format!("http://{bind}:{}", crate::hostnet::llm_server(bind, 0)?);
            web::bun_is_asked_for(rhizo, &state, &llm)
                .map_err(|e| fail(&e, "a page asks before it fetches Bun"))?;
            let said = std::cell::RefCell::default();
            let done = chat::with_bun(rhizo, &state, &llm, &said, &ok);
            done.map_err(|e| fail(&format!("{e}\n{}", said.borrow()), "a chat with Bun"))?;
            let said = std::cell::RefCell::default();
            let done = chat::with_python(rhizo, &state, &llm, &said, &ok);
            done.map_err(|e| fail(&format!("{e}\n{}", said.borrow()), "a chat with Python"))?;
            web::a_page_tries_ideas_with_bun(rhizo, &state, &llm)
                .map_err(|e| fail(&e, "ideas with tools in Bun"))?;
            ok(&["down"])?;
            // As `rhizo` says for Bun.
            up_with(&["--memory", "1024"])?;
            let llm = format!("http://{bind}:{}", crate::hostnet::llm_server(bind, 0)?);
            web::a_page_with_bun(rhizo, &state, &llm, &ok)
                .map_err(|e| fail(&e, "Stop with tools in Bun"))?;
            ok(&["down"])?;
        }
        Some(why) => report::text(&format!("[xtask] no chat with Bun: {why}")),
    }
    // Its server killed: no VM stays behind, and the next `up` works.
    let hidden = up_with(&[])?.contains("--clear-buffers");
    let ended = vmm_ends_with_its_server(&state)?;
    must(
        ended,
        "the VM ends when the server of `rhizo up` is killed",
        "its VMM gone within 10 s",
    )?;
    // Each vCPU on a host core of its own, on every VMM (change
    // `contain-speculation`, design D7), with the clearing of buffers
    // forced (design D5): where the CPU hides it, the kernel clears and
    // `rhizo up` no longer warns of it; elsewhere nothing changes.
    // And no rule for cells without a memory limit (change
    // `finite-default-limits`): said, recorded and not shown on their rows.
    let cleared = up_with(&["--pin", "--clear-buffers", "--unlimited"])?;
    ok(&["run", "idle", "--detach"])?;
    must(
        cleared.contains("--unlimited: one cell without `--mem` can take all the memory")
            && ok(&["audit", "tail"])?.contains("host unlimited")
            && !ok(&["ps", "--tree"])?.contains("(default)"),
        "`rhizo up --unlimited` says what it means and records it",
        "its warning, a `host unlimited` record, no `(default)` in `rhizo ps --tree`",
    )?;
    if crate::cpython::root().join("usr/bin/python3").exists() {
        out_of_memory("the VM has none left", (rhizo, &state), &ok)?;
    }
    let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
    must(
        !cleared.contains("--clear-buffers")
            && console.contains("rhizo: speculation: clearing this CPU's buffers") == hidden,
        "`rhizo up --clear-buffers` clears where the CPU leaks and hides that it can",
        "the kernel's line if and only if `rhizo up` named the option, and no more warning of it",
    )?;
    must(
        console.contains("[rhizo] vCPUs on host CPUs ["),
        "`rhizo up --pin` finds the VMM's vCPU threads and pins them",
        "`[rhizo] vCPUs on host CPUs [N]` in `console.log`",
    )?;
    ok(&["down"])?;
    let mut left: Vec<String> = std::fs::read_dir(&state)
        .map_err(|e| format!("cannot read {}: {e}", state.display()))?
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .collect();
    left.sort();
    // The audit log outlives every VM (design D18 of `add-cell-hierarchy`),
    // and so do the answers to `run --image` (design D5 of `add-images`),
    // the rules of groups, which start a group again, and the cells kept on the
    // page (designs D5 and D11 of `add-cell-creator`), the lockfiles `module request` took (design D5), and the
    // package proxy's log and cache once `module build` ran it (design
    // D5a): with CPython built. So does what the model gate gave to agents,
    // for those saved and loaded later (design D1 of `add-web-models`).
    let python = crate::cpython::root().join("usr/bin/python3").exists();
    let mut kept = vec![
        "audit",
        "console.log",
        "gate",
        "gate.port",
        "groups",
        "images",
        "kept",
        "proxy",
        "requests",
    ];
    kept.retain(|&k| python || k != "proxy");
    must(
        left == kept,
        &format!(
            "`rhizo down` leaves only the logs, the groups' rules, the answers, the cells kept, the \
             lockfiles taken, the proxy's cache and what the model gate keeps, not {left:?}"
        ),
        &format!("{kept:?}"),
    )?;
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&files);
    let _ = std::fs::remove_dir_all(&proxy_state);
    Ok(())
}

/// The tokens a control kernel's broker computed again to put back model
/// sessions resumed without their KV, from the line it prints at the power
/// off.
fn prefilled_again(console: &str) -> Option<u64> {
    console
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("accel: "))?
        .strip_suffix(" tokens prefilled again")?
        .parse()
        .ok()
}

/// Bytes of the control kernel's stack that the whole scenario must leave
/// unused: a request path that grows deeper fails here, not in the guard
/// page under the stack.
const STACK_MARGIN: u64 = 16 * 1024;

/// The bytes of its kernel stack a control kernel used and the stack's
/// size, from the line it prints at the power off.
fn stack_used(console: &str) -> Option<(u64, u64)> {
    let line = console
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("kernel stack: "))?;
    let (used, rest) = line.split_once(" of ")?;
    let size = rest.strip_suffix(" bytes used")?;
    let (used, size) = (used.parse().ok()?, size.parse().ok()?);
    (used <= size).then_some((used, size))
}

/// Whether a turn of the chat agent against the fake model answers right:
/// the sum of the squares below the number its snippet uses.
fn answers_right(turn: &str) -> bool {
    let number = |after: &str, end: char| {
        turn.split_once(after)?
            .1
            .split(end)
            .next()?
            .parse::<u64>()
            .ok()
    };
    match (number("range(", ')'), number("The snippet printed ", '.')) {
        (Some(n), Some(sum)) => n > 0 && sum == (n - 1) * n * (2 * n - 1) / 6,
        _ => false,
    }
}

#[cfg(test)]
mod tests;

/// The CRC-32C a snapshot file ends in, of all before it.
fn crc32c(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|i| {
        (0..8).fold(i as u32, |c, _| {
            (c >> 1) ^ (0x82f6_3b78 & (c & 1).wrapping_neg())
        })
    });
    !(bytes.iter()).fold(!0, |c, &b| (c >> 8) ^ table[usize::from(c as u8 ^ b)])
}
