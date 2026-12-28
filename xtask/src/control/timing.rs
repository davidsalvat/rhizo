//! The benchmarks through a control kernel.

use super::*;

/// The line the chat agent (`cells/python/agent_chat.py`, change
/// `add-interactive-chat`) prints once it reads its input.
pub const CHAT_READY: &str = "\x1eready";

/// The line the chat agent prints after each answer: the time it waited
/// for the model, and the whole turn in the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatTurn {
    pub model_ns: u64,
    pub agent_ns: u64,
}

impl ChatTurn {
    /// The turn `line` (`\x1eturn model_ns=M agent_ns=A`) reports, if it is
    /// one.
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.strip_prefix("\x1eturn ")?.split(' ');
        let mut field = |name: &str| {
            fields
                .next()?
                .strip_prefix(name)?
                .strip_prefix('=')?
                .parse()
                .ok()
        };
        let turn = ChatTurn {
            model_ns: field("model_ns")?,
            agent_ns: field("agent_ns")?,
        };
        fields.next().is_none().then_some(turn)
    }

    /// A turn the host timed at `total_ns`: the time outside the model,
    /// then that time's two parts, outside the agent (the control channel
    /// and waking the agent) and inside it.
    pub fn split(&self, total_ns: u64) -> [u64; 3] {
        let agent = self.agent_ns.saturating_sub(self.model_ns);
        [
            total_ns.saturating_sub(self.model_ns),
            total_ns.saturating_sub(self.agent_ns),
            agent,
        ]
    }
}

/// `call` that wants success.
pub(super) fn done(vm: &mut Vm, request: &Request) -> Result<(Body, Duration)> {
    match vm.call(request)? {
        (Message::Done { body, .. }, took) => Ok((body, took)),
        (other, _) => Err(format!("{request:?} failed: {other:?}")),
    }
}

/// `List` round trips timed per boot.
pub(super) const ROUND_TRIPS: usize = 200;

/// Rounds of run, suspend, resume, fork and kill per boot.
pub(super) const OP_ROUNDS: usize = 20;

/// The control plane's figures on every VMM (spec `benchmarks`): a `list`
/// round trip from the host through the kernel and back, and each
/// operation on an idle cell as the host sees it.
pub fn measure(
    vmms: &[Vmm],
    accel: Accel,
    metrics: &mut Vec<Metric>,
    skipped: &mut Vec<(String, String)>,
) -> Result {
    let kernel = build_kernel(Profile::Release, &["control"])?;
    for &vmm in vmms {
        if vmm.unavailable_reason(accel).is_some() {
            continue; // already reported by the boot benchmark
        }
        report::text(&format!("control plane on {}", vmm.id()));
        match measure_on(vmm, &kernel, accel) {
            Ok((m, turns)) => {
                metrics.extend(m);
                // A boot sits on one of two levels (design D1 of
                // `gate-lowest-boot`), so one boot says little.
                let boots: Option<Result<Vec<_>>> = turns.map(|first| {
                    std::iter::once(Ok(first))
                        .chain((1..CHAT_BOOTS).map(|_| chat_boot(vmm, &kernel, accel)))
                        .collect()
                });
                match boots {
                    Some(Ok(boots)) => metrics.push(chat_turn_metric(vmm, boots)),
                    Some(Err(e)) => skipped.push((format!("chat.turn_us/{}", vmm.id()), e)),
                    None => {}
                }
            }
            Err(e) => skipped.push((format!("control/{}", vmm.id()), e)),
        }
        // Its VM needs the network card the one before had.
        match busy::scope_waits(vmm, &kernel, accel) {
            Ok(mut waits) => {
                let (median, p90) = summarize(&mut waits);
                metrics.push(Metric {
                    name: "control.busy_scope_wait_us".into(),
                    guest: "rhizo".into(),
                    vmm: Some(vmm.id().into()),
                    unit: "us".into(),
                    median,
                    p90,
                    runs: waits.len(),
                    boots: Vec::new(),
                });
            }
            Err(e) => skipped.push((format!("control scope/{}", vmm.id()), e)),
        }
    }
    Ok(())
}

/// Boots `chat.turn_us` is taken from.
const CHAT_BOOTS: usize = 3;

/// The turns of a CPython agent in a VM of its own.
fn chat_boot(vmm: Vmm, kernel: &Path, accel: Accel) -> Result<Vec<f64>> {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let [turns, ..] = chat_turns(&mut vm, vmm, false)?;
    vm.shutdown();
    Ok(turns)
}

/// `chat.turn_us` from the turns of each boot.
fn chat_turn_metric(vmm: Vmm, mut boots: Vec<Vec<f64>>) -> Metric {
    let medians = boots.iter_mut().map(|turns| summarize(turns).0).collect();
    let mut turns = boots.concat();
    let (median, p90) = summarize(&mut turns);
    Metric {
        name: "chat.turn_us".into(),
        guest: "rhizo".into(),
        vmm: Some(vmm.id().into()),
        unit: "us".into(),
        median,
        p90,
        runs: turns.len(),
        boots: medians,
    }
}

/// The figures of one boot, and the chat agent's turns when CPython is
/// built.
fn measure_on(vmm: Vmm, kernel: &Path, accel: Accel) -> Result<(Vec<Metric>, Option<Vec<f64>>)> {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    report::text(&format!("  frames over the {}", vm.channel));
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let mut samples: Vec<(&str, Vec<f64>)> = vec![
        ("control.roundtrip_us", Vec::new()),
        ("control.run_us", Vec::new()),
        ("control.suspend_us", Vec::new()),
        ("control.resume_us", Vec::new()),
        ("control.fork_us", Vec::new()),
        ("control.kill_us", Vec::new()),
    ];
    for _ in 0..ROUND_TRIPS {
        samples[0].1.push(us(done(&mut vm, &Request::List)?.1));
    }
    let idle = Request::Run(Run {
        image: b"idle".to_vec(),
        argv: vec![b"idle".to_vec()],
        ..Run::default()
    });
    for _ in 0..OP_ROUNDS {
        let (Body::Cell(cell), took) = done(&mut vm, &idle)? else {
            return Err("`run` returned no cell".into());
        };
        samples[1].1.push(us(took));
        samples[2]
            .1
            .push(us(done(&mut vm, &Request::Suspend(cell))?.1));
        samples[3]
            .1
            .push(us(done(&mut vm, &Request::Resume(cell))?.1));
        let (Body::Cells(children), took) = done(&mut vm, &Request::fork(cell, 1))? else {
            return Err("`fork` returned no cells".into());
        };
        samples[4].1.push(us(took));
        samples[5]
            .1
            .push(us(done(&mut vm, &Request::Kill(cell))?.1));
        for id in children.into_iter().chain([cell]) {
            // Kill the child, then forget both.
            done(&mut vm, &Request::Kill(id))?;
            if id != cell {
                done(&mut vm, &Request::Kill(id))?;
            }
        }
    }
    samples.extend(first_outputs(&mut vm)?);
    let waits: Result<_> = (0..busy::ROUNDS)
        .map(|_| busy::host_wait(&mut vm))
        .collect();
    samples.push(("control.busy_host_wait_us", waits?));
    samples.extend(serial_probes(&mut vm)?);
    let mut waits = Vec::new();
    for _ in 0..WAIT_ROUNDS {
        waits.extend(ports::longest_wait(&mut vm)?);
    }
    if !waits.is_empty() {
        samples.push(("control.loud_port_wait_us", waits));
        samples.extend(ports::speeds(&mut vm)?);
    }
    let cpython = crate::cpython::root().join("usr/bin/python3").exists();
    let mut turns = None;
    if cpython {
        let [turn, channel, agent] = chat_turns(&mut vm, vmm, false)?;
        turns = Some(turn);
        samples.push(("breakdown.chat.channel_us", channel));
        samples.push(("breakdown.chat.agent_us", agent));
        python_module(&mut vm)?;
        let [turn, ..] = chat_turns(&mut vm, vmm, true)?;
        samples.push(("chat.static_turn_us", turn));
    }
    let metric = |name: &str, unit: &str, mut values: Vec<f64>| {
        let runs = values.len();
        let (median, p90) = summarize(&mut values);
        Metric {
            name: name.into(),
            guest: "rhizo".into(),
            vmm: Some(vmm.id().into()),
            unit: unit.into(),
            median,
            p90,
            runs,
            boots: Vec::new(),
        }
    };
    let mut metrics: Vec<Metric> = samples
        .into_iter()
        .map(|(name, values)| {
            let unit = if name.ends_with("_ns_per_byte") {
                "ns"
            } else if name.ends_with("_mib_s") {
                "MiB/s"
            } else {
                "us"
            };
            metric(name, unit, values)
        })
        .collect();
    let qemu = matches!(vmm, Vmm::QemuVirt | Vmm::QemuMicrovm | Vmm::QemuQ35);
    if cpython && qemu {
        for (name, unit, value) in snapshot_files(vm, vmm, kernel, opts)? {
            metrics.push(metric(name, unit, vec![value]));
        }
    } else {
        vm.shutdown();
    }
    Ok((metrics, turns))
}

/// Seconds a cell computes beside a busy published port.
pub(super) const WAIT_ROUNDS: usize = 5;

/// Cells started per boot and timed to their first output.
pub(super) const FIRST_OUTPUT_ROUNDS: usize = 20;

/// A cell started until the host had the first bytes it printed, as the
/// host saw it.
pub(super) struct FirstOutput {
    /// From sending the request that starts it to the first output read.
    pub(super) total: Duration,
    /// The start request's round trip.
    pub(super) reply: Duration,
    /// The kernel's own time for that request.
    pub(super) kernel: Duration,
    /// From the start request's reply to the first output read.
    pub(super) watch: Duration,
}

/// Starts one cell with `start` (`run`, or `fork` into one), which streams
/// its output after the reply (protocol version 4: no `output` request,
/// so no second round trip), waits for its end and forgets it.
pub(super) fn first_output(vm: &mut Vm, start: &Request) -> Result<FirstOutput> {
    let t0 = Instant::now();
    let id = vm.submit(start)?;
    let mut reply = None;
    let mut first = None;
    loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) if f.id == id => match Message::decode(&f) {
                Ok(Message::Done { body, ns }) => {
                    let cell = match body {
                        Body::Cell(cell) => cell,
                        Body::Cells(cells) if cells.len() == 1 => cells[0],
                        other => return Err(format!("{start:?} returned {other:?}")),
                    };
                    reply = Some((cell, ns, Instant::now()));
                }
                Ok(Message::Output { .. }) => {
                    first.get_or_insert_with(Instant::now);
                }
                Ok(Message::Ended { state, cell, .. }) => match first {
                    Some(_) if state == State::Exited(0) => break,
                    _ => return Err(format!("cell {cell} ended: {state:?}")),
                },
                other => return Err(format!("{start:?}: {other:?}")),
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) | None => {
                return Err(format!(
                    "{start:?}: no output; console:\n{}",
                    String::from_utf8_lossy(&vm.console)
                ));
            }
            Some(_) => {}
        }
    }
    let (cell, ns, replied) = reply.ok_or("output before the reply")?;
    done(vm, &Request::Kill(cell))?; // it ended: forget it
    let first = first.expect("output came before the end");
    Ok(FirstOutput {
        total: first - t0,
        reply: replied - t0,
        kernel: Duration::from_nanos(ns),
        watch: first.saturating_duration_since(replied),
    })
}

/// Spawn and fork to first output (spec `benchmarks`, change
/// `measure-control-path`): `hello` run from its executable, and a
/// `sleeper` forked from a template frozen in its sleep (the child wakes
/// at once, prints `woken` and exits), each with where its time went.
pub(super) fn first_outputs(vm: &mut Vm) -> Result<Vec<(&'static str, Vec<f64>)>> {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let hello = Request::Run(Run {
        image: b"hello".to_vec(),
        argv: vec![b"hello".to_vec()],
        watch: true,
        ..Run::default()
    });
    let (Body::Cell(template), _) = done(
        vm,
        &Request::Run(Run {
            image: b"sleeper".to_vec(),
            argv: ["sleeper", "3600000", "yield"]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    let watch = vm.submit(&Request::Output(template))?;
    loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) if f.id == watch => {
                if let Ok(Message::Output { .. }) = Message::decode(&f) {
                    break; // `ready`
                }
            }
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) | None => return Err("the sleeper printed nothing".into()),
            Some(_) => {}
        }
    }
    // With no request to serve the kernel runs it into its sleep: frozen
    // before, a child would sleep the hour.
    thread::sleep(Duration::from_millis(100));
    done(vm, &Request::Freeze(template))?;
    let fork = Request::Fork {
        cell: template,
        n: 1,
        placement: Placement::root(),
        watch: true,
    };
    let names = [
        "control.spawn_to_first_output_us",
        "breakdown.control.spawn_reply_us",
        "breakdown.control.spawn_kernel_us",
        "breakdown.control.spawn_watch_us",
        "control.fork_to_first_output_us",
        "breakdown.control.fork_reply_us",
        "breakdown.control.fork_kernel_us",
        "breakdown.control.fork_watch_us",
    ];
    let mut samples: Vec<(&str, Vec<f64>)> = names.iter().map(|&n| (n, Vec::new())).collect();
    for _ in 0..FIRST_OUTPUT_ROUNDS {
        for (i, start) in [&hello, &fork].into_iter().enumerate() {
            let f = first_output(vm, start)?;
            for (j, d) in [f.total, f.reply, f.kernel, f.watch]
                .into_iter()
                .enumerate()
            {
                samples[4 * i + j].1.push(us(d));
            }
        }
    }
    done(vm, &Request::Kill(template))?;
    done(vm, &Request::Kill(template))?;
    Ok(samples)
}

/// Bytes of the frames that time the serial line per byte.
pub(super) const PROBE_BYTES: usize = 1024;

/// Quiet before an idle round trip: longer than the kernel keeps looking
/// at the serial line often after a request.
pub(super) const QUIET: Duration = Duration::from_millis(300);

/// Idle round trips per boot.
pub(super) const IDLE_ROUND_TRIPS: usize = 10;

/// Where a round trip's time goes (change `measure-control-path`): the
/// kernel's time for a `list`; what each byte costs each way, from
/// requests the kernel refuses at once, against a `list`: a `write-file` of
/// [`PROBE_BYTES`] to no cell (bytes in), and a `run` of an executable
/// whose [`PROBE_BYTES`]-byte name the refusal repeats (bytes in and out);
/// and a `list` after [`QUIET`], when the kernel looks less often.
pub(super) fn serial_probes(vm: &mut Vm) -> Result<Vec<(&'static str, Vec<f64>)>> {
    let in_only = Request::WriteFile {
        cell: u32::MAX,
        path: b"/probe".to_vec(),
        data: vec![0; PROBE_BYTES],
    };
    let both_ways = Request::Run(Run {
        image: vec![b'x'; PROBE_BYTES],
        ..Run::default()
    });
    let mut timed = |request: &Request, quiet: Duration| -> Result<(f64, f64)> {
        let rounds = if quiet.is_zero() {
            OP_ROUNDS
        } else {
            IDLE_ROUND_TRIPS
        };
        let (mut took, mut kernel) = (Vec::new(), Vec::new());
        for _ in 0..rounds {
            thread::sleep(quiet);
            let (reply, d) = vm.call(request)?;
            let ns = match reply {
                Message::Done { ns, .. } | Message::Failed { ns, .. } => ns,
                other => return Err(format!("{request:?}: {other:?}")),
            };
            took.push(d.as_secs_f64() * 1e6);
            kernel.push(ns as f64 / 1e3);
        }
        Ok((summarize(&mut took).0, summarize(&mut kernel).0))
    };
    let (list, list_kernel) = timed(&Request::List, Duration::ZERO)?;
    let (into, _) = timed(&in_only, Duration::ZERO)?;
    let (both, _) = timed(&both_ways, Duration::ZERO)?;
    let (idle, _) = timed(&Request::List, QUIET)?;
    let per_byte = |us: f64| us.max(0.0) * 1e3 / PROBE_BYTES as f64;
    Ok(vec![
        ("breakdown.control.roundtrip_kernel_us", vec![list_kernel]),
        (
            "breakdown.control.serial_in_ns_per_byte",
            vec![per_byte(into - list)],
        ),
        (
            "breakdown.control.serial_out_ns_per_byte",
            vec![per_byte(both - into)],
        ),
        ("breakdown.control.idle_roundtrip_us", vec![idle]),
    ])
}

/// Sends chat cell `cell` a message and waits for its turn to end.
pub(super) fn chat_turn(
    vm: &mut Vm,
    cell: u32,
    partial: &mut Vec<u8>,
    turn: usize,
) -> Result<ChatTurn> {
    done(
        vm,
        &Request::Input {
            cell,
            data: format!("Turn {turn}: what is the sum?\n").into_bytes(),
        },
    )?;
    loop {
        if let Some(turn) = ChatTurn::parse(&chat_line(vm, cell, partial)?) {
            return Ok(turn);
        }
    }
}

/// Turns timed per boot for `chat.turn_us`.
pub(super) const CHAT_TURNS: usize = 20;

/// The Rhizo side of interactive turns (spec `benchmarks`, design D6 of
/// `add-interactive-chat`): a chat agent against the host's fake model,
/// each turn timed from the host's `input` request to the agent's last line
/// read back, less the time the agent waited for the model. The CPython
/// agent, or the static one (design D6 of `add-cell-modules`), whose first
/// turn adds module `python`. Each turn also split in two: the host's time
/// less the agent's own (the control channel both ways and waking the
/// agent), and the agent's own less the model's (task 3.3 of
/// `steady-workload-timings`).
pub(super) fn chat_turns(vm: &mut Vm, vmm: Vmm, fixed: bool) -> Result<[Vec<f64>; 3]> {
    let url = fake_model(vmm)?;
    let mut partial = Vec::new();
    let cell = if fixed {
        static_agent(vm, &url, &mut partial)?
    } else {
        let cell = chat_agent(vm, &url)?;
        while chat_line(vm, cell, &mut partial)? != CHAT_READY {}
        cell
    };
    let mut samples: [Vec<f64>; 3] = Default::default();
    for turn in 0..CHAT_TURNS {
        let t0 = Instant::now();
        let turn = chat_turn(vm, cell, &mut partial, turn)?;
        let total = t0.elapsed().as_nanos() as u64;
        for (s, ns) in samples.iter_mut().zip(turn.split(total)) {
            s.push(ns as f64 / 1e3);
        }
    }
    done(vm, &Request::Kill(cell))?;
    done(vm, &Request::Kill(cell))?;
    Ok(samples)
}

/// The next line watched cell `cell` prints.
pub(super) fn chat_line(vm: &mut Vm, cell: u32, partial: &mut Vec<u8>) -> Result<String> {
    loop {
        if let Some(end) = partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = partial.drain(..=end).collect();
            return Ok(String::from_utf8_lossy(&line[..end]).into_owned());
        }
        match vm.next(CHAT_STEP) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Output { cell: c, data }) if c == cell => partial.extend(data),
                Ok(Message::Ended { cell: c, state, .. }) if c == cell => {
                    return Err(format!("the chat agent ended: {state:?}"));
                }
                _ => {}
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited | Event::Disconnected(_)) | None => {
                return Err(format!(
                    "the chat agent printed nothing; console:\n{}",
                    String::from_utf8_lossy(&vm.console)
                ));
            }
            Some(Event::Bad { .. } | Event::Connected(_)) => {}
        }
    }
}
