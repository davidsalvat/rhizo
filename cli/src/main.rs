//! `rhizo`: boots a Rhizo VM with the control kernel and runs, lists,
//! suspends, resumes, forks, freezes and kills its cells, saves and loads
//! them as files, and talks to an agent in one (spec `control-plane`,
//! changes `add-control-plane`, `add-interactive-chat` and
//! `snapshots-on-disk`). Linux hosts only. Policy lives here: which
//! programs a template starts with which files, and when to suspend or
//! fork, are this tool's choices; the kernel only executes requests.

mod accel;
mod agent;
mod approvals;
mod args;
mod attach;
mod audit;
mod build;
mod chat;
mod client;
mod confine;
mod floor;
mod gate;
mod hostcheck;
mod image;
mod keys;
mod module;
mod module_cmd;
mod peer;
mod pin;
mod private;
mod proxy;
mod publish;
mod review;
mod scope;
mod screen;
mod serve;
mod sheet;
mod state;
mod stats;
mod tree;
mod turns;
mod unfinished;
mod volume;
mod watch;
mod web;

use args::{Command, FileValue};
use blake2::{Blake2b512, Digest};
use client::{Client, Reply, duration};
use rhizo_control::{Body, Message, Placement, Request, Rule, Run, State};
use rhizo_snapshot::ChainError;
use state::{Dir, Info};
use std::io::Read;
use std::process::{ExitCode, Stdio};
use std::time::{Duration, Instant};
use xtask::vmm::Vmm;

/// `rhizo keys` (task 2.1a of `add-cell-modules`).
fn cmd_keys(dir: &Dir, command: args::Keys) -> Result<(), String> {
    let paths = keys::Paths::resolve(&dir.0);
    let now = keys::now();
    let limits = (keys::OPSLIMIT, keys::MEMLIMIT);
    match command {
        args::Keys::Generate {
            purpose,
            owner,
            days,
        } => {
            let owner = owner
                .or_else(|| std::env::var("USER").ok())
                .unwrap_or_default();
            let pass = keys::new_passphrase()?;
            let key = keys::generate(&paths, purpose, &owner, days, &pass, now, limits)?;
            println!(
                "generated {} key {} (trusted in {})",
                purpose.name(),
                key.public().id,
                paths.trust.display()
            );
        }
        args::Keys::Rotate { key, grace } => {
            let pass = keys::new_passphrase()?;
            let done = keys::rotate(&paths, &key, grace, &pass, now, limits)?;
            for file in &done.resigned {
                println!("re-signed {}", file.display());
            }
            for (file, why) in &done.refused {
                println!("not re-signed {}: {why}", file.display());
            }
            println!(
                "rotated {key} to {}; {key} stays valid for {} days",
                done.key,
                grace / 86_400
            );
        }
        args::Keys::Revoke {
            keys,
            digests,
            reason,
            by,
        } => {
            let seq = keys::revoke(
                &paths,
                &keys,
                &digests,
                &reason,
                by.as_deref(),
                keys::read_passphrase,
                now,
            )?;
            println!("revocation list number {seq} signed");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    // Before anything is read or opened: what it was given is all it has.
    if let [command, given @ ..] = &words[..]
        && command == proxy::COMMAND
    {
        proxy::serve(given);
    }
    if let [command, given @ ..] = &words[..]
        && command == gate::COMMAND
    {
        gate::serve(given);
    }
    if matches!(&words[..], [command] if command == image::reader::COMMAND) {
        image::reader::main();
    }
    let result = args::parse(&words).and_then(|args| {
        let dir = Dir::resolve(args.state);
        match args.command {
            Command::Help(text) => {
                print!("{text}");
                Ok(())
            }
            Command::Up(up) => cmd_up(&dir, &up),
            Command::Serve(up) => serve::serve(&dir, &up),
            Command::Down => cmd_down(&dir),
            Command::AuditTail { filter, follow } => audit_tail(&dir, &filter, follow),
            Command::AuditVerify => audit_verify(&dir),
            Command::SnapshotUpgrade { input, output } => snapshot_upgrade(&input, &output),
            Command::AccelLs => accel_ls(&dir),
            Command::Keys(keys) => cmd_keys(&dir, keys),
            Command::Module(m) => module_cmd::run(&dir, m),
            Command::Proxy {
                lock,
                listen,
                build,
                terms,
            } => proxy::run(&dir.0, &lock, listen, &build, terms),
            Command::AccelServe(serve) => {
                let engines = serve
                    .engines
                    .into_iter()
                    .map(accel_engine)
                    .collect::<Result<_, _>>()?;
                accel::serve(&serve.listen, accel::key::read(&serve.key_file)?, engines)
            }
            Command::Run(run) if run.template == "python-agent" => {
                agent::run(&mut Client::connect(&dir)?, &run)
            }
            Command::Run(run) => cmd_run(&dir, &run).map(drop),
            Command::Create {
                file,
                group,
                code,
                check,
            } => match sheet::approved(&dir, &file, group.as_deref(), code.as_deref(), check)? {
                Some(cell) => {
                    let (id, way) = cell.make(&dir)?;
                    if way.is_some() {
                        println!("talk to it: `rhizo chat {id}`");
                    }
                    Ok(())
                }
                None => Ok(()),
            },
            Command::Test { sheet, checks } => sheet::check::test(&dir, &sheet, &checks),
            Command::Write {
                sheet,
                checks,
                llm,
                model,
            } => sheet::write::write(&dir, &sheet, &checks, (&llm, &model)),
            Command::GroupStart { file, code, check } => {
                sheet::group::start(&dir, &file, code.as_deref(), check)
            }
            Command::GroupStop(name) => sheet::group::stop(&dir, &name),
            Command::Chat(chat) => chat::run(&mut Client::connect(&dir)?, &chat),
            Command::Web(web) => web::run(&dir, web),
            Command::Ps => cmd_ps(&dir, false),
            Command::PsTree => cmd_ps(&dir, true),
            Command::Stats { id, json } => stats::run(&dir, id, json),
            Command::Fork { id, n, place } => {
                let mut client = Client::connect(&dir)?;
                let request = match placement(&mut client, &place)? {
                    None => Request::fork(id, n),
                    Some(placement) => Request::Fork {
                        cell: id,
                        n,
                        placement,
                        watch: false,
                    },
                };
                let reply = client.call(&request)?;
                let Body::Cells(children) = &reply.body else {
                    return Err(format!("unexpected reply {:?}", reply.body));
                };
                println!("forked {id} into {children:?} in {}", reply.timing());
                Ok(())
            }
            Command::Suspend(id) => {
                let reply = Client::connect(&dir)?.call(&Request::Suspend(id))?;
                let bytes = match reply.body {
                    Body::Bytes(b) => b,
                    _ => 0,
                };
                println!(
                    "suspended {id} ({} KiB snapshot) in {}",
                    bytes / 1024,
                    reply.timing()
                );
                Ok(())
            }
            Command::Resume(id) => {
                let reply = Client::connect(&dir)?.call(&Request::Resume(id))?;
                println!("resumed {id} in {}", reply.timing());
                if let Some((_, Some(newer))) = volume::cells(&reply.body) {
                    println!("{newer}");
                }
                Ok(())
            }
            Command::SuspendTree(id) => subtree(&dir, &Request::SuspendTree(id), "suspended"),
            Command::ResumeTree(id) => subtree(&dir, &Request::ResumeTree(id), "resumed"),
            Command::KillTree(id) => {
                let reply = Client::connect(&dir)?.call(&Request::KillTree(id))?;
                println!("killed {id} and its subtree in {}", reply.timing());
                Ok(())
            }
            Command::Signal { id, sig, tree } => {
                let request = Request::Signal {
                    cell: id,
                    sig,
                    group: false,
                    tree,
                };
                let reply = Client::connect(&dir)?.call(&request)?;
                let Body::Signaled { sent, pending } = &reply.body else {
                    return Err(format!("unexpected reply {:?}", reply.body));
                };
                println!("{} in {}", signaled(sig, sent, pending), reply.timing());
                Ok(())
            }
            Command::Reparent { id, to, cpus } => {
                let request = Request::Reparent { cell: id, to, cpus };
                let reply = Client::connect(&dir)?.call(&request)?;
                match (to, cpus) {
                    (0, 0) => println!("made {id} a root in {}", reply.timing()),
                    (0, cpus) => {
                        println!("made {id} a root on CPUs {cpus:#x} in {}", reply.timing())
                    }
                    (to, _) => println!("moved {id} under {to} in {}", reply.timing()),
                }
                Ok(())
            }
            Command::Approvals => approvals::list(&dir),
            Command::Approve { id, code } => approvals::approve(&dir, id, code.as_deref()),
            Command::Deny(id) => approvals::deny(&dir, id),
            Command::Policy { id, place } => policy(&mut Client::connect(&dir)?, id, &place),
            Command::Scope { id, socket, save } => scope::serve(&dir, id, save, &socket),
            Command::Freeze(id) => {
                let reply = Client::connect(&dir)?.call(&Request::Freeze(id))?;
                println!("froze {id} into a template in {}", reply.timing());
                Ok(())
            }
            Command::Publish { id, attest } => {
                let request = Request::Publish { cell: id, attest };
                let reply = Client::connect(&dir)?.call(&request)?;
                println!("published template {id} in {}", reply.timing());
                Ok(())
            }
            Command::Withdraw(id) => {
                let reply = Client::connect(&dir)?.call(&Request::Withdraw(id))?;
                println!("withdrew template {id} in {}", reply.timing());
                Ok(())
            }
            Command::Save {
                id,
                file,
                tree,
                views,
                track,
                since,
            } => save(
                &mut Client::connect(&dir)?,
                id,
                &file,
                (tree, views),
                (track, since.as_deref()),
            ),
            Command::Load {
                file,
                template,
                base,
                place,
                bind,
                bind_accel,
                bind_volume,
                publish,
            } => {
                // A diff is made whole before anything is sent.
                let (digest, bytes) = whole(&file, base.as_deref())?;
                load(
                    &mut Client::connect(&dir)?,
                    (&file, &digest, bytes),
                    template,
                    &place,
                    (bind, bind_accel, bind_volume),
                    &publish,
                )
            }
            Command::Grant {
                to,
                object,
                rights,
                label,
            } => {
                let request = Request::Grant {
                    to,
                    object,
                    rights,
                    label: label.into_bytes(),
                };
                let reply = Client::connect(&dir)?.call(&request)?;
                let Body::Grants(rows) = &reply.body else {
                    return Err(format!("unexpected reply {:?}", reply.body));
                };
                for row in rows {
                    println!(
                        "granted {} to cell {}: {}",
                        row.id,
                        row.holder,
                        grant_text(row)
                    );
                }
                println!("in {}", reply.timing());
                Ok(())
            }
            Command::Volume(v) => volume::run(&dir, v),
            Command::Image(what) => image::pull::run(&dir, &what),
            Command::Registry(what) => image::login::run(&dir, what),
            Command::Revoke(g) => {
                let reply = Client::connect(&dir)?.call(&Request::Revoke(g))?;
                println!("revoked {g} in {}", reply.timing());
                Ok(())
            }
            Command::Grants(id) => {
                let reply = Client::connect(&dir)?.list(&Request::Grants(id))?;
                let Body::Grants(rows) = &reply.body else {
                    return Err(format!("unexpected reply {:?}", reply.body));
                };
                println!(
                    "{:>6} {:>6} {:>8} {:>6}  WHAT",
                    "GRANT", "HOLDER", "GRANTOR", "FROM"
                );
                for row in rows {
                    let from = row.parent.map_or("-".to_string(), |p| p.to_string());
                    let grantor = match row.grantor {
                        0 => "host".to_string(),
                        c => c.to_string(),
                    };
                    println!(
                        "{:>6} {:>6} {grantor:>8} {from:>6}  {}",
                        row.id,
                        row.holder,
                        grant_text(row)
                    );
                }
                println!("{} grants in {}", rows.len(), reply.timing());
                Ok(())
            }
            Command::Kill(id) => {
                let reply = Client::connect(&dir)?.call(&Request::Kill(id))?;
                println!("killed {id} in {}", reply.timing());
                Ok(())
            }
            Command::Attach(id) => {
                let mut client = Client::connect(&dir)?;
                // Put back as it was when `attach` returns, however it ends.
                let terminal = attach::Terminal::take();
                if let Some(t) = &terminal {
                    attach::start(t, dir, id);
                }
                attach(&mut client, id)
            }
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            screen::fail(&e);
            ExitCode::FAILURE
        }
    }
}

/// `rhizo audit tail`: the records of the log, then, with `follow`, new
/// ones as the background server appends them.
fn audit_tail(dir: &Dir, filter: &audit::Filter, follow: bool) -> Result<(), String> {
    let log = audit::dir(&dir.0);
    let mut read = audit::Place::default();
    loop {
        let (shown, now) = audit::tail(&log, filter, read)?;
        for line in shown {
            println!("{line}");
        }
        if !follow {
            return Ok(());
        }
        read = now;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `rhizo audit verify`: fails if the chain is broken anywhere.
fn audit_verify(dir: &Dir) -> Result<(), String> {
    let log = audit::dir(&dir.0);
    let report = audit::verify(&log)?;
    for problem in &report.problems {
        println!("{problem}");
    }
    if report.dropped > 0 {
        println!(
            "the kernel dropped {} records, its ring being full (the host read too slowly)",
            report.dropped
        );
    }
    match report.problems.len() {
        0 => {
            println!(
                "{} records, chain intact ({})",
                report.records,
                log.display()
            );
            Ok(())
        }
        n => Err(format!("{n} problems in the audit log ({})", log.display())),
    }
}

/// `rhizo up`: builds the control kernel unless given, starts the
/// background server with it and waits until the kernel answers.
fn cmd_up(dir: &Dir, up: &args::Up) -> Result<(), String> {
    // After a reboot, another process may have the number of the server the
    // state names: only a server listens on the socket it left.
    let refused = std::os::unix::net::UnixStream::connect(dir.socket())
        .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
    if let Some(info) = Info::read(dir)
        && !refused
    {
        return Err(format!(
            "a VM is already up ({} on {}, state {}): `rhizo down` first",
            info.vmm,
            info.arch,
            dir.0.display()
        ));
    }
    // What a server that did not end cleanly left.
    dir.clean();
    dir.create()?;
    check_host(dir, up, std::path::Path::new("/"))?;
    if up.unlimited {
        say_unlimited(dir)?;
    }
    xtask::arch::select(up.arch);
    let vmm = serve::vmm_of(up)?;
    if let Some(reason) = vmm.unavailable_reason(up.accel) {
        return Err(format!("{} is not available: {reason}", vmm.id()));
    }
    // Refused here, before anything is built; the server takes it again.
    if let Some(path) = &up.store {
        volume::store(path, up.store_size)?;
    }
    let kernel = match &up.kernel {
        Some(path) => path.clone(),
        None => xtask::build_kernel(xtask::Profile::Release, &["control"])?,
    };
    std::fs::copy(&kernel, dir.kernel())
        .map_err(|e| format!("cannot copy {}: {e}", kernel.display()))?;
    let key = match up.accelerator {
        Some(_) => Some(accel::key::create(&dir.broker_key())?),
        None => None,
    };
    let log = std::fs::File::create(dir.log())
        .map_err(|e| format!("cannot create {}: {e}", dir.log().display()))?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--state")
        .arg(&dir.0)
        .arg("__serve")
        .args(["--vmm", vmm.id(), "--arch", up.arch.id()])
        .args(["--memory", &up.memory_mib.to_string()])
        .args(["--cpus", &up.cpus.to_string()])
        .args(["--accel", up.accel.id()])
        .args(up.pin.then_some("--pin"))
        .args(up.production.then_some("--production"))
        .args(up.clear_buffers.then_some("--clear-buffers"))
        .args(up.unlimited.then_some("--unlimited"))
        .args(up.accelerator.iter().flat_map(|a| ["--accelerator", a]))
        .args(
            up.store
                .iter()
                .flat_map(|s| ["--store".as_ref(), s.as_os_str()]),
        )
        .args(up.floor.args())
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err);
    // Its own process group: the terminal's Ctrl-C does not reach it.
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut server = cmd
        .spawn()
        .map_err(|e| format!("cannot start the server: {e}"))?;
    let deadline = Instant::now() + xtask::control::BOOT_TIMEOUT + Duration::from_secs(30);
    let info = loop {
        if let Some(info) = Info::read(dir) {
            break info;
        }
        if let Ok(Some(status)) = server.try_wait() {
            let log = std::fs::read_to_string(dir.log()).unwrap_or_default();
            return Err(format!("the VM did not start ({status}):\n{log}"));
        }
        if Instant::now() > deadline {
            let _ = server.kill();
            return Err("the VM did not answer in time".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if let Some(unseen) = &info.unseen
        && let Err(e) = report_unseen(dir, unseen, up.production)
    {
        screen::fail(&e);
    }
    let mut client = Client::connect(dir)?;
    let reply = client.list(&Request::List)?;
    volume::warn_of_full_host(&mut client);
    if let Some(key) = key
        && let Err(e) = register_fake(dir, key)
    {
        screen::fail(&e);
    }
    println!(
        "rhizo is up: {} ({}), {} MiB, {} CPU{}, kernel answering {} ms after launch; \
         control round trip {}; state in {}",
        info.vmm,
        info.arch,
        info.memory_mib,
        info.cpus,
        if info.cpus == 1 { "" } else { "s" },
        info.boot_ms,
        duration(reply.round_trip.as_nanos() as u64),
        dir.0.display()
    );
    Ok(())
}

/// Checks the host whose `/sys` and `/proc` are under `root`, records what
/// it found in the audit log, and says it: an error under `--production`,
/// for a host unfit for it (design D2 of `contain-speculation`).
fn check_host(dir: &Dir, up: &args::Up, root: &std::path::Path) -> Result<(), String> {
    let found = hostcheck::check(root, up.pin);
    let record = hostcheck::record(&found, up.production);
    let log = audit::dir(&dir.0);
    audit::append_host(&log, &record)?;
    for warning in hostcheck::warnings(&found, up.production, &log) {
        eprintln!("rhizo: warning: {warning}");
    }
    if hostcheck::refuses(&found, up.production) {
        return Err("this host is not fit for --production (see above); no VM was started".into());
    }
    Ok(())
}

/// Records in the audit log that a VM starts with `up --unlimited`, and says
/// what that means (change `finite-default-limits`, design D6).
fn say_unlimited(dir: &Dir) -> Result<(), String> {
    let record = serde_json::json!({ "kind": "unlimited" });
    audit::append_host(&audit::dir(&dir.0), &record)?;
    eprintln!(
        "rhizo: warning: --unlimited: one cell without `--mem` can take all the memory of the VM"
    );
    Ok(())
}

/// Says what the kernel does not see (`unseen`, its words) and records it in
/// the audit log. Never a refusal, `--production` or not: most cloud
/// machines hide it, and their owner cannot change that (design D2 of
/// `contain-speculation`).
fn report_unseen(dir: &Dir, unseen: &str, production: bool) -> Result<(), String> {
    let warnings = hostcheck::unseen_warnings(unseen);
    for warning in &warnings {
        eprintln!("rhizo: warning: {}", shown(warning.as_bytes()));
    }
    let record = hostcheck::unseen_record(unseen, &warnings, production);
    audit::append_host(&audit::dir(&dir.0), &record)
}

/// The engine `rhizo accel serve` runs for `engine`.
fn accel_engine(engine: args::Engine) -> Result<Box<dyn accel::Engine>, String> {
    Ok(match engine {
        args::Engine::Fake { mem } => Box::new(accel::Fake::new(mem)),
        args::Engine::Llama { server, model } => {
            let model = accel::gguf::read(&model)?;
            Box::new(accel::llama::Llama::new(&server, model)?)
        }
        args::Engine::Api {
            server,
            model,
            key_env,
            long,
        } => {
            use accel::api::{Api, Lifetime};
            let key = accel::api::key_from_env(&key_env)?;
            let lifetime = if long {
                Lifetime::Long
            } else {
                Lifetime::Short
            };
            Box::new(Api::new(
                &server,
                &model,
                key,
                accel::api::secret()?,
                lifetime,
            )?)
        }
    })
}

/// Registers the fake engine of the VM's broker as accelerator `fake`
/// (`up --accelerator fake`): its one model, the device memory the broker
/// starts with, as much of cells' memory for its sessions' KV in
/// snapshots, all of its time and 64 sessions.
fn register_fake(dir: &Dir, key: rhizo_accel::greet::Key) -> Result<(), String> {
    let request = Request::Accel {
        name: b"fake".to_vec(),
        models: vec![accel::fake_model()],
        budget: rhizo_control::AccelBudget {
            mem: 1 << 30,
            kv_host: 1 << 30,
            time: 1000,
            sessions: 64,
        },
        key: rhizo_control::AccelKey(key.0),
    };
    let reply = Client::connect(dir)?
        .call(&request)
        .map_err(|e| format!("the VM is up, but its accelerator is not: {e}"))?;
    println!("accelerator fake registered in {}", reply.timing());
    Ok(())
}

/// `rhizo accel ls`: the accelerators, and each handle the host granted on
/// one with its holder's domain, its budget and its open sessions.
fn accel_ls(dir: &Dir) -> Result<(), String> {
    let reply = Client::connect(dir)?.call(&Request::Accels)?;
    let Body::Accels(accels) = &reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    for a in accels {
        let b = &a.budget;
        println!(
            "accelerator {} `{}`: {} model{}, {} device memory, {}% of its time, {} sessions",
            a.id,
            shown(&a.name),
            a.models,
            if a.models == 1 { "" } else { "s" },
            bytes_text(b.mem),
            b.time / 10,
            b.sessions
        );
        println!(
            "  {:>6} {:>6} {:>6} {:>10} {:>5} {:>8}",
            "GRANT", "CELL", "DOMAIN", "MEM", "TIME", "SESSIONS"
        );
        for u in &a.held {
            println!(
                "  {:>6} {:>6} {:>6} {:>10} {:>4}% {:>3} of {}",
                u.grant,
                u.holder,
                u.domain,
                bytes_text(u.budget.mem),
                u.budget.time / 10,
                u.sessions,
                u.budget.sessions
            );
        }
    }
    println!("{} accelerators in {}", accels.len(), reply.timing());
    Ok(())
}

/// Bytes for people, in whole GiB or MiB where they divide.
fn bytes_text(n: u64) -> String {
    match n {
        n if n >= 1 << 30 && n % (1 << 30) == 0 => format!("{} GiB", n >> 30),
        n if n >= 1 << 20 && n % (1 << 20) == 0 => format!("{} MiB", n >> 20),
        n => format!("{n} B"),
    }
}

/// `rhizo snapshot upgrade`: converts a file saved by a kernel of an older
/// format version to the current one, a version at a time, checks it as a
/// kernel would, and writes it (design D20 of `add-cell-hierarchy`).
fn snapshot_upgrade(input: &std::path::Path, output: &std::path::Path) -> Result<(), String> {
    let bytes =
        std::fs::read(input).map_err(|e| format!("cannot read {}: {e}", input.display()))?;
    let version = |b: &[u8]| {
        b.get(8..12)
            .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
    };
    let from = version(&bytes);
    let upgraded = rhizo_snapshot::upgrade_file(bytes, rhizo_snapshot::crc32c).map_err(|e| {
        format!(
            "{}: cannot convert it ({e:?}); this rhizo converts format versions {} to {}",
            input.display(),
            rhizo_snapshot::OLDEST,
            rhizo_snapshot::VERSION
        )
    })?;
    private::write(output, &upgraded)?;
    println!(
        "upgraded {} (format version {}) to {} (version {})",
        input.display(),
        from.unwrap_or(0),
        output.display(),
        rhizo_snapshot::VERSION
    );
    Ok(())
}

/// `rhizo down`: asks the kernel to power off and waits for the server,
/// which leaves only the console log in the state directory.
fn cmd_down(dir: &Dir) -> Result<(), String> {
    let t0 = Instant::now();
    let (info, reply) = Client::power_off(dir).map_err(|e| {
        if !dir.state().exists() {
            return e;
        }
        format!(
            "the kernel did not answer the power off ({e}); its console log is in {}",
            dir.0.display()
        )
    })?;
    // The server removes the state, last, once the VMM has ended.
    let gone = |within: Duration| {
        let deadline = Instant::now() + within;
        while dir.state().exists() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    };
    if !gone(Duration::from_secs(10)) {
        // The VMM did not end with the kernel's power off: end it.
        let _ = std::process::Command::new("kill")
            .arg(info.vmm_pid.to_string())
            .status();
        if !gone(Duration::from_secs(5)) {
            return Err("the VM did not stop".into());
        }
    }
    println!(
        "rhizo is down: power off requested{}, VM gone {} after the request",
        reply.map_or(String::new(), |r| format!(" in {}", r.timing())),
        duration(t0.elapsed().as_nanos() as u64)
    );
    Ok(())
}

/// A path in a cell, and what is there.
type Put = (Vec<u8>, Vec<u8>);

/// What `run`'s `--file`s put.
fn files(run: &args::Run) -> Result<Vec<Put>, String> {
    let read = |(path, value): &(String, FileValue)| {
        let data = match value {
            FileValue::Text(text) => text.clone().into_bytes(),
            FileValue::Read(data) => data.clone(),
            FileValue::Host(host) => std::fs::read(host)
                .map_err(|e| format!("--file {path}: cannot read {}: {e}", host.display()))?,
        };
        Ok((path.clone().into_bytes(), data))
    };
    run.files.iter().map(read).collect()
}

/// The request that starts `run`'s template.
fn template(run: &args::Run) -> Result<Run, String> {
    let (image, files_from, argv0) = match run.template.as_str() {
        "python" => ("cpython", "cpython-files", "/usr/bin/python3"),
        name => (name, "", name),
    };
    Ok(Run {
        image: image.as_bytes().to_vec(),
        files_from: files_from.as_bytes().to_vec(),
        argv: std::iter::once(argv0)
            .chain(run.args.iter().map(String::as_str))
            .map(|a| a.as_bytes().to_vec())
            .collect(),
        envp: run.env.iter().map(|e| e.clone().into_bytes()).collect(),
        files: files(run)?,
        input: run.input,
        modules: match &run.modules {
            None => None,
            Some(path) => {
                let at = |e: String| format!("--modules {}: {e}", path.display());
                let text = std::fs::read_to_string(path).map_err(|e| at(e.to_string()))?;
                Some(Box::new(tree::parse_policy(&text).map_err(at)?))
            }
        },
        ..Run::default()
    })
}

/// The rule of the model endpoint `--egress model` names, as the guest
/// reaches it: the one `--llm` gives, or the gate if it says `gate`, opened
/// in the deny floor for the cell, else the one `rhizo up --model` gave.
fn model_rule(client: &Client, llm: Option<&str>) -> Result<Option<Rule>, String> {
    let Some(url) = llm else {
        return Ok(client.info.floor.as_ref().and_then(|f| f.model));
    };
    let vmm = Vmm::parse(&client.info.vmm)?;
    let endpoint = match url {
        "gate" => gate::endpoint(&client.dir, vmm)?,
        url => agent::guest_endpoint(url, vmm)?,
    };
    floor::opening(client, &endpoint).map(Some)
}

/// The placement `place` gives, `None` for the defaults.
fn placement(client: &mut Client, place: &tree::Place) -> Result<Option<Placement>, String> {
    if place.is_default() {
        return Ok(None);
    }
    let model = model_rule(client, place.llm.as_deref())?;
    place.placement(model).map(Some)
}

/// A builder's placement (design D5 of `add-cell-modules`): a root whose
/// egress, and so its ceiling, is the package proxy `rhizo up --index`
/// named and nothing else; its label and limits as given.
fn builder_placement(client: &Client, run: &args::Run) -> Result<Placement, String> {
    let p = &run.place;
    if p.parent.is_some()
        || p.egress.is_some()
        || p.ceiling.is_some()
        || run.llm.is_some()
        || run.accel.is_some()
        || run.modules.is_some()
    {
        return Err(
            "--builder: a builder is a root whose egress is the package proxy alone \
             (no --parent, --egress, --ceiling, --llm, --accel or --modules)"
                .into(),
        );
    }
    Ok(Placement {
        egress: rhizo_control::Egress::Rules(index_rules(client, "--builder")?),
        ..p.placement(None)?
    })
}

/// The package proxy's rules, as `rhizo up --index` gave them; `what`
/// names the command that needs them.
pub(crate) fn index_rules(client: &Client, what: &str) -> Result<Vec<Rule>, String> {
    let index = client
        .info
        .floor
        .as_ref()
        .map(|f| f.index.clone())
        .unwrap_or_default();
    if index.is_empty() {
        return Err(format!(
            "{what}: no package proxy; give it with `rhizo up --index HOST:PORT`"
        ));
    }
    Ok(index)
}

/// Starts the cell of `run`, and returns it.
fn cmd_run(dir: &Dir, run: &args::Run) -> Result<u32, String> {
    let mut client = Client::connect(dir)?;
    let place = tree::Place {
        llm: run.llm.clone(),
        ..run.place.clone()
    };
    // Attached, its output comes right after the reply.
    let watch = !run.detach;
    let accel = run.accel.iter().map(|a| rhizo_control::AccelGrant {
        accel: a.name.clone().into_bytes(),
        rights: a.rights,
        label: a.label.clone().into_bytes(),
        budget: a.budget,
    });
    let placement = match run.builder {
        true => builder_placement(&client, run)?,
        false => placement(&mut client, &place)?.unwrap_or_else(Placement::root),
    };
    // A kernel of the version before has them in a request after it.
    let at_once = client.protocol == rhizo_control::VERSION;
    let (placement, asked) = match at_once {
        true => (placement, None),
        false => held(placement, &place),
    };
    run.publish.take(&mut client)?;
    let log = audit::dir(&dir.0);
    let before = audit::end(&log);
    let request = Run {
        placement,
        watch,
        accel: accel.collect(),
        volumes: run.volumes.clone(),
        builder: run.builder,
        cpu_profile: run.cpu_profile,
        budgets: match at_once {
            true => place.budgets()?,
            false => rhizo_control::Budgets::NONE,
        },
        ..template(run)?
    };
    let (id, reply) = match &run.image {
        Some(image) => image::run::start(&mut client, image, run, request)?,
        None => {
            let reply = client.call(&Request::Run(request))?;
            match reply.body {
                Body::Cell(id) => (id, reply),
                other => return Err(format!("unexpected reply {other:?}")),
            }
        }
    };
    let published = run.publish.name(&mut client, id)?;
    if !at_once {
        give_budgets(&mut client, id, &place, asked)?;
    }
    screen::say(&format!("cell {id} started in {}", reply.timing()));
    published.iter().for_each(|line| screen::say(line));
    if run.detach {
        return Ok(id);
    }
    let state = attach_to(&mut client, id, watch.then_some(reply.id))?;
    // The end that came says no more than `faulted`: the host's log says
    // whether it was for want of memory (change `finite-default-limits`).
    if state == State::Fault
        && let Some(detail) = audit::end_of(&log, id, before, Duration::from_secs(2))
        && let Some(why) = want_of_memory(&detail, place.memory.is_some())
    {
        screen::say(&format!("cell {id} {why}"));
    }
    Ok(id)
}

/// What `run` prints of a cell whose end the kernel recorded as `detail`,
/// if it was for want of memory; `own`: it had a memory limit.
fn want_of_memory(detail: &str, own: bool) -> Option<String> {
    let why = detail.strip_prefix("Fault: out of memory: ")?;
    let hint = match own {
        _ if why.starts_with("it reached its own limit") => "; a larger `--mem` gives it more",
        true => "",
        false => "; `--mem` gives a cell memory of its own",
    };
    Some(format!("ran out of memory: {why}{hint}"))
}

/// What `kill --signal` reached, for people: the cells it was sent to and
/// the suspended ones that hold it until they are resumed.
fn signaled(sig: u8, sent: &[u32], pending: &[u32]) -> String {
    let cells = |ids: &[u32]| {
        ids.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (sent, pending) {
        ([], []) => {
            format!("signal {sig} reached no cell (a suspended cell holds no real-time signal)")
        }
        (sent, []) => format!("sent signal {sig} to {}", cells(sent)),
        ([], pending) => format!(
            "signal {sig} pending in suspended {} until resumed",
            cells(pending)
        ),
        (sent, pending) => format!(
            "sent signal {sig} to {}; pending in suspended {} until resumed",
            cells(sent),
            cells(pending)
        ),
    }
}

/// Shows cell `id`'s output until it ends.
fn attach(client: &mut Client, id: u32) -> Result<(), String> {
    attach_to(client, id, None).map(|_| ())
}

/// Shows cell `id`'s output until it ends, as request `watch` streams it,
/// or an `output` request when `None`. Returns how it ended.
fn attach_to(client: &mut Client, id: u32, watch: Option<u32>) -> Result<State, String> {
    let watch = match watch {
        Some(w) => w,
        None => client.send(&Request::Output(id))?,
    };
    let mut out = screen::Screen::new(std::io::stdout(), screen::stdout());
    loop {
        match client.next()? {
            (w, Message::Output { data, .. }) if w == watch => out.show(&data),
            (w, Message::Ended { state, signal, .. }) if w == watch => {
                let end = match signal {
                    Some(sig) => match args::signal_name(sig) {
                        Some(name) => format!("killed by signal {sig} ({name})"),
                        None => format!("killed by signal {sig}"),
                    },
                    None => describe(state),
                };
                out.end(&format!("cell {id} {end}"));
                return Ok(state);
            }
            (w, Message::Failed { error, .. }) if w == watch => {
                return Err(format!("cell {id}: {}", error.as_str()));
            }
            _ => {}
        }
    }
}

/// `rhizo save`: the snapshot, or with `tree` the bundle of the subtree,
/// or with `views` the snapshot holding its live views as snapshot views,
/// comes over TCP through the VM's network card (design D2 of
/// `snapshots-on-disk`), and is written once all came. With `track`, the
/// cell's pages are tracked from this save on; with `since`, the file of
/// its last tracked save, only the pages written since are saved, the
/// file naming that one by its digest (change `diff-save`, design D2).
fn save(
    client: &mut Client,
    id: u32,
    file: &std::path::Path,
    (tree, views): (bool, bool),
    (track, since): (bool, Option<&std::path::Path>),
) -> Result<(), String> {
    let crc = rhizo_snapshot::crc32c;
    // The base's export id, and its digest for the diff to name it by.
    let base = match since {
        None => None,
        Some(path) => {
            // Writing the diff over its own base would lose the base.
            if same_file(path, file) {
                return Err(format!(
                    "{} is the base itself: save the diff to another file",
                    file.display()
                ));
            }
            let bytes =
                std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let id = rhizo_snapshot::saved(&bytes, crc)
                .map_err(|e| format!("{}: {e:?}", path.display()))?
                .export_id;
            if id == 0 {
                return Err(format!(
                    "{} is no tracked save: save the cell whole with --track",
                    path.display()
                ));
            }
            let digest: [u8; 64] = Blake2b512::digest(&bytes).into();
            Some((id, digest, path))
        }
    };
    let (bytes, reply) = receive(client, |host| match (tree, views) {
        (true, _) => Request::SaveTree { cell: id, host },
        (false, true) => Request::SaveViews { cell: id, host },
        (false, false) => Request::Save {
            cell: id,
            host,
            track,
            since: base.map(|b| b.0),
        },
    })?;
    let crossed = crc_of(&bytes);
    let (bytes, diff) = match base {
        Some((_, digest, path)) => (
            rhizo_snapshot::name_base(&bytes, &digest, crc)
                .map_err(|e| format!("the kernel's diff: {e:?}"))?,
            format!(", a diff of {}", path.display()),
        ),
        None => (bytes, String::new()),
    };
    // Recorded before any of it is on disk: no save is there unrecorded.
    audit_file(
        client,
        file,
        serde_json::json!({
            "kind": "saved",
            "cell": id,
            "tree": tree,
            "digest": module::digest(&bytes),
            "crc": crossed,
        }),
    )?;
    private::write(file, &bytes)?;
    println!(
        "saved {id} to {} ({}{diff}) in {}, {}",
        file.display(),
        size(bytes.len()),
        reply.timing(),
        rate(bytes.len(), reply.round_trip)
    );
    Ok(())
}

/// The CRC-32C that `bytes`, a snapshot or a bundle, end in, as the kernel's
/// audit records write it. Of the bytes that cross to or from the kernel it
/// joins its record to `rhizo`'s: a diff's file ends in another.
fn crc_of(bytes: &[u8]) -> String {
    let crc = bytes.last_chunk().copied().unwrap_or_default();
    format!("{:08x}", u32::from_le_bytes(crc))
}

/// Appends `record`, of a cell saved to `file` or loaded from it, to the
/// audit log. The bytes never pass the control channel, so the kernel
/// cannot tell which file it was.
fn audit_file(
    client: &Client,
    file: &std::path::Path,
    mut record: serde_json::Value,
) -> Result<(), String> {
    let at = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    record["file"] = at.to_string_lossy().into();
    audit::append_host(&audit::dir(&client.dir.0), &record)
}

/// The bytes request `request` (made for the host's end of a transfer)
/// has the kernel send over TCP through the VM's network card, and its
/// reply.
pub(crate) fn receive(
    client: &mut Client,
    request: impl FnOnce(rhizo_control::Host) -> Request,
) -> Result<(Vec<u8>, Reply), String> {
    let transfer = xtask::control::Transfer::new(Vmm::parse(&client.info.vmm)?)?;
    let host = transfer.host;
    // A snapshot is made whole in the VM's memory before it is sent.
    let received = transfer.receive(u64::from(client.info.memory_mib) << 20);
    let reply = client.call(&request(host))?;
    let bytes = received.join().map_err(|_| "the transfer panicked")??;
    let sent = match reply.body {
        Body::Bytes(n) | Body::Saved { bytes: n, .. } => Some(n),
        _ => None,
    };
    if sent != Some(bytes.len() as u64) {
        return Err(format!(
            "received {} bytes, the kernel sent {:?}",
            bytes.len(),
            reply.body
        ));
    }
    Ok((bytes, reply))
}

/// A `load` request of `bytes`, which go over TCP through the VM's network
/// card: its reply.
fn send_load(
    client: &mut Client,
    bytes: Vec<u8>,
    template: bool,
    placement: Placement,
    bind: Vec<rhizo_control::Bind>,
) -> Result<Reply, String> {
    send_bound_load(
        client,
        bytes,
        template,
        placement,
        (bind, Vec::new(), Vec::new()),
    )
}

/// What the options of `load` bind to the cell's labels: cells,
/// accelerators and volumes.
type Bound = (
    Vec<rhizo_control::Bind>,
    Vec<rhizo_control::AccelGrant>,
    Vec<rhizo_control::VolumeBind>,
);

/// [`send_load`] whose cell's model sessions take accelerator handles
/// (`--bind-accel`), and which takes volumes (`--bind-volume`).
fn send_bound_load(
    client: &mut Client,
    bytes: Vec<u8>,
    template: bool,
    placement: Placement,
    (bind, bind_accel, bind_volume): Bound,
) -> Result<Reply, String> {
    sent(client, bytes, |size, host| Request::Load {
        size,
        template,
        host,
        placement,
        bind,
        bind_accel,
        bind_volume,
    })
}

/// The reply to the load `request` makes for `bytes`, of their count and
/// where the kernel fetches them.
pub(crate) fn sent(
    client: &mut Client,
    bytes: Vec<u8>,
    request: impl FnOnce(u64, rhizo_control::Host) -> Request,
) -> Result<Reply, String> {
    let size = bytes.len() as u64;
    let transfer = xtask::control::Transfer::new(Vmm::parse(&client.info.vmm)?)?;
    let host = transfer.host;
    let sent = transfer.send(bytes);
    let reply = client.call(&request(size, host))?;
    sent.join().map_err(|_| "the transfer panicked")??;
    Ok(reply)
}

/// The digest of `file`, and the bytes `rhizo load` sends for it: a diff
/// naming its base by digest is rebuilt whole against the files of `base`
/// or of its own directory that have the digests it and its bases name,
/// following the chain (design D3 of `diff-save`); any other file as it is.
fn whole(
    file: &std::path::Path,
    base: Option<&std::path::Path>,
) -> Result<(String, Vec<u8>), String> {
    let crc = rhizo_snapshot::crc32c;
    let read = |p: &std::path::Path| {
        std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
    };
    let bytes = read(file)?;
    let digest = module::digest(&bytes);
    if !rhizo_snapshot::is_diff_save(&bytes, crc) {
        return Ok((digest, bytes));
    }
    let dirs: Vec<&std::path::Path> = base
        .into_iter()
        .chain(Some(file.parent().unwrap_or(std::path::Path::new("."))))
        .map(|d| match d.as_os_str().is_empty() {
            true => std::path::Path::new("."),
            false => d,
        })
        .collect();
    // The snapshot files in reach, by digest: each read once to hash it,
    // and again only if the chain uses it.
    let mut found = std::collections::HashMap::new();
    for dir in &dirs {
        let entries =
            std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for path in entries.filter_map(|e| Some(e.ok()?.path())) {
            if let Some(digest) = snapshot_digest(&path)? {
                found.insert(digest, path);
            }
        }
    }
    let shown = |d: &[u8; 64]| module::digest_text(d);
    let dirs_text = dirs
        .iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(" or ");
    rhizo_snapshot::rebuild_chain(
        bytes,
        |want| found.get(want).and_then(|p| std::fs::read(p).ok()),
        |b| Blake2b512::digest(b).into(),
        crc,
    )
    .map(|whole| (digest, whole))
    .map_err(|e| {
        let why = match e {
            ChainError::Missing(d) => {
                format!("no file of base digest {} in {dirs_text}", shown(&d))
            }
            ChainError::NotItsBase(d) => {
                format!("the file found for base digest {} has another", shown(&d))
            }
            ChainError::Loop(d) => format!("its chain of bases loops at digest {}", shown(&d)),
            ChainError::Format { link: 0, error } => format!("cannot rebuild it: {error:?}"),
            ChainError::Format { link, error } => {
                format!("cannot rebuild it: base {link} of its chain: {error:?}")
            }
        };
        format!("{}: {why}", file.display())
    })
}

/// The BLAKE2b-512 digest of `path` if it is a regular file that starts
/// as a snapshot does, read once from one open (never blocking on a FIFO
/// or a device). `None` for anything else, or what cannot be opened.
fn snapshot_digest(path: &std::path::Path) -> Result<Option<[u8; 64]>, String> {
    use std::os::unix::fs::OpenOptionsExt;
    // Opening a FIFO does not wait for a writer.
    let Ok(mut f) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return Ok(None);
    };
    let mut magic = [0; 8];
    if !f.metadata().is_ok_and(|m| m.is_file())
        || f.read_exact(&mut magic).is_err()
        || &magic != rhizo_snapshot::MAGIC
    {
        return Ok(None);
    }
    let (mut hash, mut chunk) = (Blake2b512::new(), vec![0; 1 << 20]);
    hash.update(magic);
    loop {
        match f.read(&mut chunk) {
            Ok(0) => return Ok(Some(hash.finalize().into())),
            Ok(n) => hash.update(&chunk[..n]),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
    }
}

/// Whether `a` and `b` are one file (device and inode), however named.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// `rhizo load`: the file goes over TCP through the VM's network card.
fn load(
    client: &mut Client,
    (file, digest, bytes): (&std::path::Path, &str, Vec<u8>),
    template: bool,
    place: &tree::Place,
    (bind, bind_accel, bind_volume): Bound,
    publish: &publish::Publish,
) -> Result<(), String> {
    if !publish.ports.is_empty() && bytes.starts_with(rhizo_snapshot::bundle::MAGIC) {
        return Err(format!(
            "{} holds a subtree: --publish is for one cell",
            file.display()
        ));
    }
    let placement = placement(client, place)?.unwrap_or_else(Placement::root);
    let (placement, asked) = held(placement, place);
    let recorded = match bind.is_empty() {
        true => None,
        false => decoded(&bytes).map(|s| s.handles()),
    };
    let bound = bound_text(&bind, |label| {
        let handles = &recorded.as_ref()?.handles;
        let cell = |h: &&rhizo_snapshot::Handle| h.kind == rhizo_snapshot::HandleKind::Cell;
        let mut of = handles.iter().filter(cell);
        let handle = of.find(|h| h.label.as_bytes() == label)?;
        Some(handle.rights.bits())
    });
    let (n, crossed) = (bytes.len(), crc_of(&bytes));
    let over = match (place.memory, template) {
        (Some(limit), false) => past_limit(&bytes, limit),
        _ => None,
    };
    publish.take(client)?;
    let reply = send_bound_load(
        client,
        bytes,
        template,
        placement,
        (bind, bind_accel, bind_volume),
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    let published = match reply.body {
        Body::Cell(cell) => publish.name(client, cell)?,
        _ => Vec::new(),
    };
    let made: &[u32] = match &reply.body {
        Body::Cell(cell) => std::slice::from_ref(cell),
        body => volume::cells(body).map_or(&[], |(cells, _)| cells),
    };
    audit_file(
        client,
        file,
        serde_json::json!({
            "kind": "loaded",
            "cells": made,
            "template": template,
            "digest": digest,
            "crc": crossed,
        }),
    )
    .map_err(|e| format!("{} is loaded as {made:?}, unrecorded: {e}", file.display()))?;
    let what = match (&reply.body, template) {
        (Body::Cell(cell), true) => format!("template {cell}"),
        (Body::Cell(cell), false) => format!("suspended cell {cell}"),
        // A subtree's file (design D13 of `add-cell-hierarchy`).
        (Body::Cells(_) | Body::Newer { .. }, _) => format!("running cells {made:?}"),
        _ => return Err(format!("unexpected reply {:?}", reply.body)),
    };
    // A subtree's file takes no placement, so no budget either.
    if let Body::Cell(cell) = reply.body {
        give_budgets(client, cell, place, asked)?;
    }
    println!(
        "loaded {} as {what} ({}) in {}, {}",
        file.display(),
        size(n),
        reply.timing(),
        rate(n, reply.round_trip)
    );
    published.iter().for_each(|line| println!("{line}"));
    if let Some(over) = over {
        println!("{over}");
    }
    print!("{bound}");
    if let Some((_, Some(newer))) = volume::cells(&reply.body) {
        println!("{newer}");
    }
    Ok(())
}

/// The cell's snapshot in `bytes`, of either architecture; `None` for a
/// subtree's file, or one the kernel refuses.
fn decoded(bytes: &[u8]) -> Option<rhizo_snapshot::Snapshot> {
    use rhizo_cell::elf::Machine;
    [Machine::Aarch64, Machine::X86_64]
        .into_iter()
        .find_map(|m| {
            rhizo_snapshot::Snapshot::from_bytes(bytes.to_vec(), m, rhizo_snapshot::crc32c).ok()
        })
}

/// A line for each of the bindings `bind`: the rights its handle gets, and
/// those the file, which nobody vouches for, `asked` for under its label
/// (design D2 of `bind-states-the-rights`).
fn bound_text(bind: &[rhizo_control::Bind], asked: impl Fn(&[u8]) -> Option<u16>) -> String {
    use rhizo_control::rights::text;
    let line = |b: &rhizo_control::Bind| {
        let asked = asked(&b.label).unwrap_or(0);
        format!(
            "{} on cell {}: {} (the file asked for {})\n",
            shown(&b.label),
            b.cell,
            text(asked & b.rights),
            text(asked)
        )
    };
    bind.iter().map(line).collect()
}

/// What to say of a cell whose snapshot `bytes` hold more pages and files
/// than its memory limit of `limit` bytes: resumed, it keeps them (spec
/// `cell-hierarchy`, "What a restored cell counts").
fn past_limit(bytes: &[u8], limit: u64) -> Option<String> {
    // A subtree's file is none: the kernel places it.
    let snapshot = decoded(bytes)?;
    let pages: u64 = (0..snapshot.pages())
        .map(|i| snapshot.page(i).size.bytes())
        .sum();
    let held = pages + snapshot.files().charged();
    (held > limit).then(|| {
        format!(
            "its pages and files take {}, past its memory limit of {}: it keeps them and gets \
             no more memory until it frees some or the limit is raised",
            size(held as usize),
            size(limit as usize)
        )
    })
}

/// What a grant is on, its rights and its label, for people.
fn grant_text(row: &rhizo_control::GrantInfo) -> String {
    let rights = rhizo_control::rights::text(row.rights);
    let (what, dir) = match row.object {
        rhizo_control::Held::Cell(c) => (format!("cell {c}"), "cell"),
        rhizo_control::Held::Endpoint(e) => (format!("channel {} end {}", e >> 1, e & 1), "chan"),
        rhizo_control::Held::Accel(a) => (format!("accelerator {a}"), "accel"),
        // It has no entry there: it is a directory of the cell.
        rhizo_control::Held::Volume(v) => (format!("volume {v}"), ""),
    };
    let label = shown(&row.label);
    let at = match (label.is_empty(), dir) {
        (true, _) => "(no label)".to_string(),
        (_, "") => label,
        _ => format!("/run/rhizo/{dir}/{label}"),
    };
    format!("{what} [{rights}] as {at}")
}

/// Text a cell or a module chose, for the operator's terminal: characters
/// that move the cursor, colour the text, change its order or cannot be seen
/// are written as `\u{...}`. Letters that look alike stay as they are.
pub(crate) fn shown(text: &[u8]) -> String {
    let mut out = String::new();
    for c in String::from_utf8_lossy(text).chars() {
        let unseen = matches!(
            c,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{feff}' | '\u{e0000}'..='\u{e007f}'
        );
        if (c.is_control() && c != '\t') || unseen {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` with each of its lines as [`shown`].
pub(crate) fn shown_lines(text: &[u8]) -> String {
    let lines = text.split(|&b| b == b'\n');
    let lines = lines.map(|l| shown(l.strip_suffix(b"\r").unwrap_or(l)));
    lines.collect::<Vec<_>>().join("\n")
}

fn refusal(error: rhizo_control::Error, message: &[u8]) -> String {
    if message.is_empty() {
        error.as_str().to_string()
    } else {
        format!("{}: {}", error.as_str(), String::from_utf8_lossy(message))
    }
}

fn size(bytes: usize) -> String {
    format!("{:.1} MiB", bytes as f64 / (1 << 20) as f64)
}

fn rate(bytes: usize, took: Duration) -> String {
    format!(
        "{:.2} MiB/s",
        bytes as f64 / (1 << 20) as f64 / took.as_secs_f64().max(1e-9)
    )
}

fn describe(state: State) -> String {
    match state {
        State::Running => "running".into(),
        State::Suspended { bytes } => format!("suspended ({} KiB)", bytes / 1024),
        State::Exited(code) => format!("exited {code}"),
        State::Fault => "faulted".into(),
        State::Killed => "killed".into(),
        State::Template => "template".into(),
    }
}

/// The state of row `c`, and whether it is an image that stays loaded.
fn described(c: &rhizo_control::CellInfo) -> String {
    match image::listed(c) {
        Some(_) => "image".into(),
        None => describe(c.state),
    }
}

fn cmd_ps(dir: &Dir, as_tree: bool) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    let reply: Reply = client.list(&Request::List)?;
    let Body::List(cells) = &reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    if let Some(missing) = reply.missing() {
        eprintln!("rhizo: {missing}");
    }
    let listed = publish::listed(dir);
    let ports = |cell| publish::shown(&listed, cell);
    if as_tree {
        for row in tree::tree_rows(cells, client.info.leave_free, described, ports) {
            println!("{row}");
        }
        println!("({} cells, listed in {})", cells.len(), reply.timing());
        return Ok(());
    }
    println!("{:<6} {:<22} IMAGE", "ID", "STATE");
    for c in cells {
        println!(
            "{:<6} {:<22} {}{}",
            c.id,
            described(c),
            image::listed(c).unwrap_or_else(|| shown(&c.image)),
            ports(c.id)
        );
    }
    println!("({} cells, listed in {})", cells.len(), reply.timing());
    Ok(())
}

/// `suspend --tree` or `resume --tree`: the cells it reached.
fn subtree(dir: &Dir, request: &Request, done: &str) -> Result<(), String> {
    let reply = Client::connect(dir)?.call(request)?;
    let Some((cells, newer)) = volume::cells(&reply.body) else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    println!("{done} {cells:?} in {}", reply.timing());
    newer.iter().for_each(|line| println!("{line}"));
    Ok(())
}

/// `rhizo policy`: the egress and ceiling given, then the limits,
/// network budget and deadline given (limits not given stay as they
/// are).
fn policy(client: &mut Client, id: u32, place: &tree::Place) -> Result<(), String> {
    let model = model_rule(client, place.llm.as_deref())?;
    if let Some(egress) = &place.egress {
        let reply = client.call(&Request::Policy {
            cell: id,
            egress: egress.resolve(model)?,
            ceiling: place.ceiling(model)?,
        })?;
        println!("set {id}'s egress in {}", reply.timing());
    }
    let budgets = place.budgets()?;
    if place.has_limits() || budgets != rhizo_control::Budgets::NONE {
        let limits = limits_now(client, id, place)?;
        let reply = client.call(&Request::Limits {
            cell: id,
            limits,
            budgets,
        })?;
        println!(
            "set {id}'s limits to {} in {}",
            tree::show_limits(&limits),
            reply.timing()
        );
    }
    Ok(())
}

/// Cell `id`'s limits with those `place` gives in place of its own.
fn limits_now(
    client: &mut Client,
    id: u32,
    place: &tree::Place,
) -> Result<rhizo_control::Limits, String> {
    let reply = client.list(&Request::List)?;
    let Body::List(cells) = reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    let now = cells
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.tree.as_ref())
        .ok_or_else(|| format!("cell {id} is not in the tree"))?
        .limits;
    Ok(rhizo_control::Limits {
        memory: place.memory.unwrap_or(now.memory),
        cpu_ns: place.cpu_ns.unwrap_or(now.cpu_ns),
        sockets: place.sockets.unwrap_or(now.sockets),
        cells: place.cells.unwrap_or(now.cells),
    })
}

/// The placement to send for a `run` that cannot carry its budgets, or a
/// `load`: with a network budget its
/// egress and ceiling are held at `none`, and given back as the second
/// part, until [`give_budgets`] has set the budget (decision 5 of
/// `add-budgets-v2`).
fn held(mut placement: Placement, place: &tree::Place) -> (Placement, Option<Asked>) {
    if !place.holds_egress() {
        return (placement, None);
    }
    let egress = core::mem::replace(&mut placement.egress, rhizo_control::Egress::None);
    let ceiling = placement.ceiling.take();
    (placement, Some((egress, ceiling)))
}

/// An egress and ceiling held back.
type Asked = (rhizo_control::Egress, Option<rhizo_control::Egress>);

/// Gives cell `id`, just made by `run` or `load`, the network budget and
/// deadline `place` asks for, then the egress `asked` held back (design
/// D7 of `add-budgets-v2`). If either is refused the cell is killed, unless
/// it ended before: then there is nothing to hold.
fn give_budgets(
    client: &mut Client,
    id: u32,
    place: &tree::Place,
    asked: Option<Asked>,
) -> Result<(), String> {
    let budgets = place.budgets()?;
    let give = |client: &mut Client| -> Result<(), String> {
        if budgets != rhizo_control::Budgets::NONE {
            let limits = limits_now(client, id, place)?;
            client.call(&Request::Limits {
                cell: id,
                limits,
                budgets,
            })?;
        }
        if let Some((egress, ceiling)) = asked {
            client.call(&Request::Policy {
                cell: id,
                egress,
                ceiling,
            })?;
        }
        Ok(())
    };
    give(client).or_else(|e| {
        if has_ended(client, id) {
            return Ok(());
        }
        let killed = match client.call(&Request::Kill(id)) {
            Ok(_) => "killed".to_string(),
            Err(k) => format!("not killed either: {k}"),
        };
        Err(format!("cell {id}'s budget: {e}; the cell is {killed}"))
    })
}

fn has_ended(client: &mut Client, id: u32) -> bool {
    let Ok(Body::List(cells)) = client.list(&Request::List).map(|r| r.body) else {
        return false;
    };
    let cell = cells.iter().find(|c| c.id == id);
    cell.is_some_and(|c| matches!(c.state, State::Exited(_) | State::Fault | State::Killed))
}

#[cfg(test)]
mod tests {
    /// The rights a bound handle gets are those given that the file asks
    /// for; what the file chose is shown as text.
    #[test]
    fn a_binding_shows_what_the_file_asked_for() {
        use rhizo_control::{Bind, rights::*};
        let shown = |label: &[u8], asked, rights| {
            let bind = Bind {
                label: label.to_vec(),
                cell: 3,
                rights,
            };
            super::bound_text(&[bind], |_| Some(asked))
        };
        assert_eq!(
            shown(b"tools", OBSERVE | MESSAGE | CONTROL, OBSERVE | INPUT),
            "tools on cell 3: observe (the file asked for observe,message,control)\n"
        );
        assert_eq!(
            shown(b"a\x1b[2J", MESSAGE | 0xa000, MESSAGE),
            "a\\u{1b}[2J on cell 3: message (the file asked for message,0xa000)\n"
        );
    }

    /// What `kill --signal` prints of its reply.
    #[test]
    fn kill_signal_names_what_it_reached() {
        use super::signaled;
        assert_eq!(signaled(15, &[3, 4], &[]), "sent signal 15 to 3, 4");
        assert_eq!(
            signaled(2, &[3], &[5]),
            "sent signal 2 to 3; pending in suspended 5 until resumed"
        );
        assert_eq!(
            signaled(15, &[], &[5]),
            "signal 15 pending in suspended 5 until resumed"
        );
        assert!(signaled(40, &[], &[]).starts_with("signal 40 reached no cell"));
    }

    /// The state a host left when it went down names a process: another has
    /// its number after the reboot, and nobody listens on the socket.
    #[test]
    fn up_takes_no_other_process_for_the_last_vm() {
        use super::*;
        use std::os::unix::net::UnixListener;
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-reboot-{}", std::process::id())));
        dir.create().unwrap();
        let words = ["up", "--kernel", "/nonexistent/kernel"].map(String::from);
        let Command::Up(up) = args::parse(&words).unwrap().command else {
            panic!("not `up`");
        };
        let up_again = || {
            let info = Info {
                pid: std::process::id(),
                vmm_pid: 0,
                vmm: "qemu-virt".into(),
                arch: "aarch64".into(),
                memory_mib: 256,
                cpus: 1,
                boot_ms: 1,
                protocol: None,
                floor: None,
                unseen: None,
                pinned: false,
                production: false,
                leave_free: true,
                store: None,
            };
            info.write(&dir).unwrap();
            cmd_up(&dir, &up).unwrap_err()
        };
        let server = UnixListener::bind(dir.socket()).unwrap();
        let e = up_again();
        assert!(e.contains("already up"), "{e}");
        drop(server);
        // It goes on, to a kernel that is not there (or a VMM).
        let e = up_again();
        assert!(!e.contains("already up"), "{e}");
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    /// A host that cannot be read is unfit: `--production` starts nothing,
    /// without it `up` goes on, and the log holds both checks.
    #[test]
    fn production_refuses_an_unfit_host() {
        use super::*;
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-unfit-{}", std::process::id())));
        dir.create().unwrap();
        let nothing = std::path::Path::new("/nonexistent");
        let mut results = Vec::new();
        for words in [&["up"][..], &["up", "--production"]] {
            let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            let Command::Up(up) = args::parse(&words).unwrap().command else {
                panic!("not `up`");
            };
            results.push(check_host(&dir, &up, nothing));
        }
        assert_eq!(results[0], Ok(()));
        assert!(
            results[1]
                .as_ref()
                .is_err_and(|e| e.contains("--production"))
        );
        let log = audit::dir(&dir.0);
        audit::verify(&log).expect("chained");
        let filter = audit::Filter::default();
        let (lines, _) = audit::tail(&log, &filter, Default::default()).unwrap();
        assert_eq!(lines.iter().filter(|l| l.contains("host-check")).count(), 2);
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    /// `up --unlimited` leaves a record of it in the audit log (change
    /// `finite-default-limits`).
    #[test]
    fn unlimited_is_recorded() {
        use super::*;
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-all-{}", std::process::id())));
        dir.create().unwrap();
        say_unlimited(&dir).unwrap();
        let log = audit::dir(&dir.0);
        let filter = audit::Filter::default();
        let (lines, _) = audit::tail(&log, &filter, Default::default()).unwrap();
        assert!(
            lines.iter().any(|l| l.contains("host unlimited")),
            "{lines:?}"
        );
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    /// Only an end for want of memory is told, with `--mem` to a cell that
    /// was started without it.
    #[test]
    fn a_cell_out_of_memory_is_told_of_mem() {
        let said = |own| super::want_of_memory("Fault: out of memory: none left", own);
        let without = said(false).unwrap();
        assert!(without.contains("none left") && without.contains("`--mem`"));
        assert!(!said(true).unwrap().contains("--mem"));
        let own = "Fault: out of memory: it reached its own limit of 8 MiB; it held 8 MiB";
        let own = super::want_of_memory(own, true).unwrap();
        assert!(own.ends_with("held 8 MiB; a larger `--mem` gives it more"));
        assert_eq!(super::want_of_memory("Fault", false), None);
    }

    /// What moves the cursor, colours or reorders text is written out, from
    /// ESC to C1 controls, bidirectional overrides and characters nobody
    /// sees; the rest stays.
    #[test]
    fn shown_text_only_prints() {
        let shown = |b: &[u8]| super::shown(b);
        assert_eq!(shown("a\tñ 猫 -_".as_bytes()), "a\tñ 猫 -_");
        assert_eq!(shown(b"\x1b[2K\x07\x7f"), r"\u{1b}[2K\u{7}\u{7f}");
        assert_eq!(shown("\u{9b}1A\u{85}".as_bytes()), r"\u{9b}1A\u{85}");
        assert_eq!(shown(b"good\rbad\n"), r"good\u{d}bad\u{a}");
        let turned = "\u{202e}txt\u{2066}\u{200f}\u{61c}";
        assert_eq!(
            shown(turned.as_bytes()),
            r"\u{202e}txt\u{2066}\u{200f}\u{61c}"
        );
        for c in "\u{ad}\u{180e}\u{200b}\u{200d}\u{2028}\u{2060}\u{feff}\u{e0041}".chars() {
            let name = format!("num{c}py");
            let out = format!("num{}py", c.escape_unicode());
            assert_eq!(shown(name.as_bytes()), out);
        }
        assert_eq!(shown(b"\x9b\xff!"), "\u{fffd}\u{fffd}!");
        assert_eq!(
            super::shown_lines(b"one\r\ntwo\x1bc\rx\n"),
            "one\ntwo\\u{1b}c\\u{d}x\n"
        );
    }
    /// `rhizo load` finds a diff's bases among regular snapshot files only,
    /// never waiting on a FIFO beside them, and `rhizo save --since`
    /// knows its base however the two files are named (change
    /// `diff-save`, task 3.1).
    #[test]
    fn bases_are_regular_snapshot_files_known_by_identity() {
        use super::Digest as _;
        let dir = std::env::temp_dir().join(format!("rhizo-bases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.rhz");
        let v10 = include_bytes!("../../crates/rhizo-snapshot/tests/data/version-10.rhz");
        std::fs::write(&old, v10).unwrap();
        // `rhizo load` finds bases among regular snapshot files only, and
        // a FIFO beside them does not stop it (it is never opened to wait).
        let digest: [u8; 64] = super::Blake2b512::digest(v10).into();
        assert_eq!(super::snapshot_digest(&old), Ok(Some(digest)));
        let fifo = dir.join("fifo.rhz");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c` is a valid NUL-terminated path for the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(super::snapshot_digest(&fifo), Ok(None));
        let text = dir.join("text.rhz");
        std::fs::write(&text, b"not a snapshot").unwrap();
        assert_eq!(super::snapshot_digest(&text), Ok(None));
        // A diff saved over its own base is refused, however it is named.
        let link = dir.join("link.rhz");
        std::os::unix::fs::symlink(&old, &link).unwrap();
        assert!(super::same_file(&old, &dir.join(".").join("old.rhz")));
        assert!(super::same_file(&old, &link));
        assert!(!super::same_file(&old, &text) && !super::same_file(&old, &dir.join("none")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `rhizo load --memory` says when the cell's pages and files are more
    /// than the limit, and nothing otherwise.
    #[test]
    fn a_load_past_its_limit_is_told() {
        let v10 = include_bytes!("../../crates/rhizo-snapshot/tests/data/version-10.rhz");
        let bytes = rhizo_snapshot::upgrade_file(v10.to_vec(), rhizo_snapshot::crc32c).unwrap();
        let said = super::past_limit(&bytes, 4096).expect("past one page");
        assert!(said.contains("past its memory limit of 0.0 MiB"), "{said}");
        assert_eq!(super::past_limit(&bytes, 1 << 30), None);
        assert_eq!(super::past_limit(b"a subtree's file", 0), None);
    }

    /// `rhizo snapshot upgrade` converts a file a version-10 kernel saved
    /// (recorded in `rhizo-snapshot`'s test data), five versions older,
    /// into one the current kernel loads, leaves a current file as it is,
    /// and refuses a damaged one (design D20 of `add-cell-hierarchy`).
    #[test]
    fn snapshot_upgrade_converts_a_version_10_file() {
        let dir = std::env::temp_dir().join(format!("rhizo-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("old.rhz"), dir.join("new.rhz"));
        let v10 = include_bytes!("../../crates/rhizo-snapshot/tests/data/version-10.rhz");
        std::fs::write(&old, v10).unwrap();
        super::snapshot_upgrade(&old, &new).unwrap();
        let bytes = std::fs::read(&new).unwrap();
        let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        assert_eq!(version, rhizo_snapshot::VERSION);
        let again = dir.join("again.rhz");
        super::snapshot_upgrade(&new, &again).unwrap();
        assert_eq!(
            std::fs::read(&again).unwrap(),
            bytes,
            "a current file stays"
        );
        let mut bad = v10.to_vec();
        bad[40] ^= 1;
        std::fs::write(&old, bad).unwrap();
        let e = super::snapshot_upgrade(&old, &new).unwrap_err();
        assert!(e.contains("Checksum"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
