//! How long a cell waits for the CPU beside requests that never stop (design
//! D6 of `requests-leave-the-cpu`), through `rhizo up` and `rhizo scope`.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Requests one client keeps on their way.
const ASKED: u32 = 64;

/// Rounds of a second for each figure of the benchmark.
pub(super) const ROUNDS: usize = 5;

/// The longest a cell that computes for a second waited for the CPU, in
/// microseconds, beside requests of the host itself, which no server limits.
pub(super) fn host_wait(vm: &mut Vm) -> Result<f64> {
    let spin = Run {
        image: b"spin".to_vec(),
        argv: [&b"spin"[..], b"gap", b"1000"].map(Vec::from).to_vec(),
        watch: true,
        ..Run::default()
    };
    for _ in 0..ASKED {
        vm.submit(&Request::List)?;
    }
    vm.submit(&Request::Run(spin))?;
    let (mut asked, mut said, mut ended) = (ASKED, Vec::new(), None);
    while ended.is_none() || asked > 0 {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Done {
                    body: Body::List(_),
                    ..
                }) => match ended {
                    None => _ = vm.submit(&Request::List)?,
                    Some(_) => asked -= 1,
                },
                Ok(Message::Done { .. } | Message::Audit(_)) => {}
                Ok(Message::Output { data, .. }) => said.extend(data),
                Ok(Message::Ended { cell, .. }) => ended = Some(cell),
                other => return Err(format!("beside a cell that computes: {other:?}")),
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) | None => return Err("a busy host: no answer".into()),
            Some(_) => {}
        }
    }
    if let Some(cell) = ended {
        done(vm, &Request::Kill(cell))?; // it ended: forget it
    }
    let said = String::from_utf8_lossy(&said);
    let longest = said.split_whitespace().next().and_then(|n| n.parse().ok());
    longest.ok_or_else(|| format!("`spin gap` said {said:?}"))
}

/// What [`longest_wait`] finds beside the requests of a scope the cell is
/// outside of, in a VM of its own.
pub(super) fn scope_waits(vmm: Vmm, kernel: &Path, accel: Accel) -> Result<Vec<f64>> {
    crate::cargo(&["build", "--release", "-p", "rhizo-cli", "--bin", "rhizo"])?;
    let rhizo = target_dir().join("release").join("rhizo");
    let state = target_dir()
        .join("bench")
        .join(format!("busy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let command = |args: &[&str]| {
        let out = Command::new(&rhizo)
            .arg("--state")
            .arg(&state)
            .args(args)
            .output();
        let out = out.map_err(|e| format!("cannot run {}: {e}", rhizo.display()))?;
        match out.status.success() {
            true => Ok(()),
            false => Err(format!(
                "`rhizo {}`: {}",
                args[0],
                String::from_utf8_lossy(&out.stderr)
            )),
        }
    };
    let kernel = kernel.to_string_lossy();
    let arch = arch::current().id();
    let up = ["up", "--vmm", vmm.id(), "--arch", arch, "--cpus", "1"];
    command(&[&up[..], &["--accel", accel.id(), "--kernel", &kernel]].concat())?;
    let measured = (|| {
        let operator = UnixStream::connect(socket_in(&state));
        let mut operator = operator.map_err(|e| e.to_string())?;
        let root = idle(&mut operator)?;
        let scope = Scope::start(&rhizo, &state, root)?;
        (0..ROUNDS)
            .map(|_| longest_wait(&mut operator, scope.connect()?))
            .collect()
    })();
    command(&["down"])?;
    let _ = std::fs::remove_dir_all(&state);
    measured
}

/// Starts a cell that waits, the root of the scope.
fn idle(client: &mut UnixStream) -> Result<u32> {
    let run = Request::Run(Run {
        image: "idle".into(),
        argv: vec!["idle".into()],
        ..Run::default()
    });
    client
        .write_all(&run.encode(1))
        .map_err(|e| e.to_string())?;
    match read_reply(client, 1)? {
        Message::Done {
            body: Body::Cell(cell),
            ..
        } => Ok(cell),
        other => Err(format!("no cell to scope: {other:?}")),
    }
}

/// The longest a cell started over `client` waited for the CPU, while
/// `busy` has [`ASKED`] `list` on their way.
fn longest_wait(client: &mut UnixStream, busy: UnixStream) -> Result<f64> {
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let asking = s.spawn(|| ask(busy, &stop));
        let said = gap(client);
        stop.store(true, Ordering::Relaxed);
        asking.join().map_err(|_| "a client panicked")??;
        said
    })
}

/// Asks for lists until told to stop and all are answered.
fn ask(busy: UnixStream, stop: &AtomicBool) -> Result {
    let mut writes = busy.try_clone().map_err(|e| e.to_string())?;
    let mut list = |id| {
        let sent = writes.write_all(&Request::List.encode(id));
        sent.map_err(|e| e.to_string())
    };
    for id in 1..=ASKED {
        list(id)?;
    }
    let mut left = ASKED;
    let mut replies = Frames(stdio::BufReader::new(busy), Decoder::any_version());
    while left > 0 {
        match replies.within(Duration::from_secs(60))? {
            Some((id, Message::Done { .. })) if !stop.load(Ordering::Relaxed) => list(id)?,
            Some((_, Message::Done { .. })) => left -= 1,
            other => return Err(format!("a `list` got {other:?}")),
        }
    }
    Ok(())
}

/// Lets a cell compute for a second; what it says of its longest wait, in
/// microseconds.
fn gap(client: &mut UnixStream) -> Result<f64> {
    let run = Request::Run(Run {
        image: "spin".into(),
        argv: ["spin", "gap", "1000"].map(Vec::from).to_vec(),
        watch: true,
        ..Run::default()
    });
    client
        .write_all(&run.encode(2))
        .map_err(|e| e.to_string())?;
    let replies = client.try_clone().map_err(|e| e.to_string())?;
    let mut replies = Frames(stdio::BufReader::new(replies), Decoder::any_version());
    let mut said = Vec::new();
    let cell = loop {
        match replies.within(Duration::from_secs(60))? {
            Some((_, Message::Output { data, .. })) => said.extend(data),
            Some((_, Message::Ended { cell, .. })) => break cell,
            Some((_, Message::Done { .. })) => {}
            other => return Err(format!("a cell that computes: {other:?}")),
        }
    };
    let forget = Request::Kill(cell).encode(3); // it ended
    client.write_all(&forget).map_err(|e| e.to_string())?;
    read_reply(client, 3)?;
    let said = String::from_utf8_lossy(&said);
    let longest = said.split_whitespace().next().and_then(|n| n.parse().ok());
    longest.ok_or_else(|| format!("`spin gap` said {said:?}"))
}
