//! Rhizo's agent through files on the host (design D17 of
//! `add-vm-comparison`, task 7.4): a control kernel in the same VMM and
//! shape as the other rows, driven in-process as `rhizo` drives it; the
//! agent saved to a file under `target/`, whole and as a diff, and loaded
//! back from the whole file until it answers.

use super::{CPUS, MEMORY_MIB, SAMPLES, Samples, add};
use crate::control::{Event, Transfer, Vm, run_options};
use crate::vmm::{Accel, Vmm};
use crate::{Result, report};
use rhizo_control::{Body, Message, Placement, Request, Run};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

/// How long one step may take: a 128 MiB snapshot over TCP included.
const STEP: Duration = Duration::from_secs(120);

/// `runs` boots of the control kernel `kernel` on `vmm`, `SAMPLES` agents
/// of `mib` MiB each: its samples. `digest`: the agent's answer as the
/// other rows had it, which every answer here must equal; `dir`: where
/// the files go.
pub fn measure(
    vmm: Vmm,
    accel: Accel,
    kernel: &Path,
    runs: usize,
    mib: u16,
    digest: Option<&str>,
    dir: &Path,
) -> Result<Samples> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut samples = Samples::new();
    let mut expected = digest.map(str::to_string);
    for boot in 0..runs {
        report::text(&format!(
            "compare: rhizo through files, {mib} MiB, boot {} of {runs} on {}",
            boot + 1,
            vmm.id()
        ));
        let mut vm = Vm::start(
            vmm,
            kernel,
            run_options(accel, CPUS, MEMORY_MIB),
            Stdio::null(),
        )?;
        for when in ["first", "later"] {
            beside_a_spinner(&mut vm, vmm, mib, &mut samples)?;
            probe(&mut vm, when, &samples);
        }
        let spinner = spin(&mut vm, mib)?;
        let alone = longest_wait(&mut vm, spinner)?;
        eprintln!("PROBE alone: longest wait {alone} us");
        for _ in 0..3 {
            round(&mut vm, vmm, mib, &mut expected, dir, &mut samples)?;
            let last = |n: &str| last(&samples, n);
            eprintln!(
                "PROBE load after a save: bytes {} us, reply {} us, answer {} us",
                last("file_load_bytes_us"),
                last("file_load_until_reply_us"),
                last("file_load_answer_us")
            );
        }
        vm.shutdown();
        let mut vm = Vm::start(
            vmm,
            kernel,
            run_options(accel, CPUS, MEMORY_MIB),
            Stdio::null(),
        )?;
        let bytes = std::fs::read(dir.join("kept.rhz")).map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        let (loaded, sent) = load(&mut vm, vmm, bytes)?;
        let replied = Instant::now();
        done(&mut vm, &Request::Resume(loaded))?;
        done(&mut vm, &Request::Output(loaded))?;
        let resumed = Instant::now();
        check(&mut expected, ask(&mut vm, loaded, &mut Vec::new())?)?;
        eprintln!(
            "PROBE load in a fresh VM: bytes {} us, reply {} us, answer {} us, all {} us",
            sent.1.duration_since(sent.0).as_micros(),
            replied.duration_since(sent.1).as_micros(),
            resumed.elapsed().as_micros(),
            t0.elapsed().as_micros()
        );
        vm.shutdown();
    }
    // The parts of a whole save and load, as the host saw them: the
    // bytes go by TCP through the VM's network card.
    for ((name, _), values) in &samples {
        if name.starts_with("file_save_") || name.starts_with("file_load_") {
            let mut v = values.clone();
            v.sort_by(f64::total_cmp);
            report::text(&format!(
                "compare: rhizo through files, {mib} MiB, {name}: median {:.0} µs",
                v[v.len() / 2]
            ));
        }
    }
    Ok(samples)
}

/// One agent: started and asked once, saved whole (tracked), resumed and
/// asked again, saved as a diff, killed, and loaded from the whole file
/// until it answers.
fn round(
    vm: &mut Vm,
    vmm: Vmm,
    mib: u16,
    expected: &mut Option<String>,
    dir: &Path,
    samples: &mut Samples,
) -> Result {
    let micros = |t0: Instant| t0.elapsed().as_secs_f64() * 1e6;
    let size = mib.to_string();
    let (Body::Cell(cell), _) = done(
        vm,
        &Request::Run(Run {
            image: b"agent_state".to_vec(),
            argv: vec![b"agent_state".to_vec(), size.into_bytes()],
            input: true,
            ..Run::default()
        }),
    )?
    else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Output(cell))?;
    let mut out = Vec::new();
    line(vm, cell, &mut out, "agent-ready ")?;
    check(expected, ask(vm, cell, &mut out)?)?;

    let whole = dir.join("whole.rhz");
    let t0 = Instant::now();
    done(vm, &Request::Suspend(cell))?;
    let suspended = Instant::now();
    let (bytes, export_id, parts) = save(vm, vmm, cell, None)?;
    let saved = Instant::now();
    write(&whole, &bytes)?;
    write(&dir.join("kept.rhz"), &bytes)?;
    add(samples, "file_suspend_us", "us", micros(t0));
    // Where the whole save's time goes, as the host sees it (not in the
    // table: the design D17 figures are the ones above).
    let gap = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e6;
    for (name, value) in [
        ("file_save_suspend_us", gap(t0, suspended)),
        (
            "file_save_until_connect_us",
            gap(suspended, parts.connected),
        ),
        (
            "file_save_until_first_byte_us",
            gap(parts.connected, parts.first),
        ),
        ("file_save_bytes_us", gap(parts.first, parts.last)),
        ("file_save_until_reply_us", gap(parts.last, saved)),
        ("file_save_disk_us", micros(saved)),
    ] {
        add(samples, name, "us", value);
    }
    add(samples, "file_snapshot_bytes", "bytes", bytes.len() as f64);

    done(vm, &Request::Resume(cell))?;
    check(expected, ask(vm, cell, &mut out)?)?;
    let diff = dir.join("diff.rhz");
    let t0 = Instant::now();
    done(vm, &Request::Suspend(cell))?;
    let (bytes, _, _) = save(vm, vmm, cell, Some(export_id))?;
    write(&diff, &bytes)?;
    add(samples, "file_diff_us", "us", micros(t0));
    add(samples, "file_diff_bytes", "bytes", bytes.len() as f64);
    forget(vm, cell)?;

    let t0 = Instant::now();
    let bytes =
        std::fs::read(&whole).map_err(|e| format!("cannot read {}: {e}", whole.display()))?;
    let read = Instant::now();
    let (loaded, sent) = load(vm, vmm, bytes)?;
    let replied = Instant::now();
    done(vm, &Request::Resume(loaded))?;
    done(vm, &Request::Output(loaded))?;
    let resumed = Instant::now();
    let mut out = Vec::new();
    check(expected, ask(vm, loaded, &mut out)?)?;
    add(samples, "file_resume_us", "us", micros(t0));
    for (name, value) in [
        ("file_load_disk_us", gap(t0, read)),
        ("file_load_until_connect_us", gap(read, sent.0)),
        ("file_load_bytes_us", gap(sent.0, sent.1)),
        ("file_load_until_reply_us", gap(sent.1, replied)),
        ("file_load_resume_us", gap(replied, resumed)),
        ("file_load_answer_us", micros(resumed)),
    ] {
        add(samples, name, "us", value);
    }
    forget(vm, loaded)?;
    for file in [&whole, &diff] {
        let _ = std::fs::remove_file(file);
    }
    Ok(())
}

/// Every answer carries the first one's digest.
fn check(expected: &mut Option<String>, answer: String) -> Result {
    match expected {
        Some(d) if *d != answer => Err(format!(
            "the agent answered digest {answer} through files, {d} elsewhere"
        )),
        Some(_) => Ok(()),
        None => {
            *expected = Some(answer);
            Ok(())
        }
    }
}

/// `call` that wants success.
fn done(vm: &mut Vm, request: &Request) -> Result<(Body, Duration)> {
    match vm.call(request)? {
        (Message::Done { body, .. }, took) => Ok((body, took)),
        (other, _) => Err(format!("{request:?} failed: {other:?}")),
    }
}

/// Kills `cell` and forgets it.
fn forget(vm: &mut Vm, cell: u32) -> Result {
    done(vm, &Request::Kill(cell))?;
    done(vm, &Request::Kill(cell)).map(drop)
}

/// Sends the agent one request and returns the digest it answered. The
/// answer is read from the frames as they come, the input's reply among
/// them, so none is dropped while waiting.
fn ask(vm: &mut Vm, cell: u32, out: &mut Vec<u8>) -> Result<String> {
    let id = vm.submit(&Request::Input {
        cell,
        data: b"go\n".to_vec(),
    })?;
    let answer = line_or(vm, cell, out, "agent-answer ", Some(id))?;
    Ok(answer.rsplit(' ').next().unwrap_or_default().to_string())
}

/// The first line of `cell`'s output holding `text`.
fn line(vm: &mut Vm, cell: u32, out: &mut Vec<u8>, text: &str) -> Result<String> {
    line_or(vm, cell, out, text, None)
}

/// [`line`], failing if request `reply` is answered with anything but
/// `Done`.
fn line_or(
    vm: &mut Vm,
    cell: u32,
    out: &mut Vec<u8>,
    text: &str,
    reply: Option<u32>,
) -> Result<String> {
    let deadline = Instant::now() + STEP;
    loop {
        while let Some(end) = out.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = out.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line[..end]).into_owned();
            if line.contains(text) {
                return Ok(line);
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match vm.next(left) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Output { cell: c, data }) if c == cell => out.extend(data),
                Ok(Message::Ended { cell: c, state, .. }) if c == cell => {
                    return Err(format!("the agent ended before `{text}`: {state:?}"));
                }
                Ok(m) if Some(f.id) == reply && !matches!(m, Message::Done { .. }) => {
                    return Err(format!("the agent's input was refused: {m:?}"));
                }
                _ => {}
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited | Event::Disconnected(_)) | None => {
                return Err(format!(
                    "the agent printed no `{text}`; console:\n{}",
                    String::from_utf8_lossy(&vm.console)
                ));
            }
            Some(_) => {}
        }
    }
}

/// A whole save of an agent, then a load, each beside a cell that spins, and
/// the longest that cell waited for the CPU meanwhile (task 2.2 of
/// `speed-up-snapshot-transfers`): breakdown lines, not in the table.
fn beside_a_spinner(vm: &mut Vm, vmm: Vmm, mib: u16, samples: &mut Samples) -> Result {
    let micros = |t0: Instant| t0.elapsed().as_secs_f64() * 1e6;
    let size = mib.to_string();
    let agent = run(vm, &[b"agent_state", size.as_bytes()], true)?;
    done(vm, &Request::Output(agent))?;
    line(vm, agent, &mut Vec::new(), "agent-ready ")?;
    done(vm, &Request::Suspend(agent))?;
    let spinner = spin(vm, mib)?;
    let t0 = Instant::now();
    let (bytes, _, _) = save(vm, vmm, agent, None)?;
    add(samples, "file_save_busy_us", "us", micros(t0));
    let longest = longest_wait(vm, spinner)?;
    add(samples, "file_save_cell_wait_us", "us", longest);
    let spinner = spin(vm, mib)?;
    let t0 = Instant::now();
    let (copy, _) = load(vm, vmm, bytes)?;
    add(samples, "file_load_busy_us", "us", micros(t0));
    let longest = longest_wait(vm, spinner)?;
    add(samples, "file_load_cell_wait_us", "us", longest);
    forget(vm, agent)?;
    forget(vm, copy)
}

/// Runs a cell of `argv`.
fn run(vm: &mut Vm, argv: &[&[u8]], input: bool) -> Result<u32> {
    let request = Request::Run(Run {
        image: argv[0].to_vec(),
        argv: argv.iter().map(|a| a.to_vec()).collect(),
        input,
        ..Run::default()
    });
    match done(vm, &request)? {
        (Body::Cell(cell), _) => Ok(cell),
        (other, _) => Err(format!("`run` replied {other:?}")),
    }
}

/// Starts a cell that spins for longer than a transfer of `mib` MiB takes at
/// a sixth of the CPU: its output and end would be dropped while a reply is
/// awaited.
fn spin(vm: &mut Vm, mib: u16) -> Result<u32> {
    let ms = (3_000 + 150 * u32::from(mib)).to_string();
    let spinner = run(vm, &[b"spin", b"gap", ms.as_bytes()], false)?;
    done(vm, &Request::Output(spinner))?;
    Ok(spinner)
}

/// Waits for the end of `spinner` and forgets it; the longest it waited for
/// the CPU, in microseconds.
fn longest_wait(vm: &mut Vm, spinner: u32) -> Result<f64> {
    let mut out = Vec::new();
    loop {
        match vm.next(STEP).map(|e| match e {
            Event::Frame(f) => Message::decode(&f).ok(),
            _ => None,
        }) {
            Some(Some(Message::Output { cell, data })) if cell == spinner => out.extend(data),
            Some(Some(Message::Ended { cell, .. })) if cell == spinner => break,
            Some(_) => {}
            None => return Err("the spinner did not end".into()),
        }
    }
    let text = String::from_utf8_lossy(&out);
    let longest = text.split_whitespace().next();
    let longest = longest.and_then(|w| w.parse::<f64>().ok());
    let longest = longest.ok_or_else(|| format!("the spinner printed {text:?}"))?;
    // It ended: one kill forgets it.
    done(vm, &Request::Kill(spinner))?;
    Ok(longest)
}

/// When the bytes of a save reached the host: the guest's connection
/// admitted, its first byte and its last.
struct Arrival {
    connected: Instant,
    first: Instant,
    last: Instant,
}

/// The snapshot of suspended `cell`, tracked from now on, or a diff since
/// the tracked save `since`; the export id of this save; and when its
/// bytes came.
fn save(vm: &mut Vm, vmm: Vmm, cell: u32, since: Option<u64>) -> Result<(Vec<u8>, u64, Arrival)> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let most = u64::from(MEMORY_MIB) << 20;
    let received = thread::spawn(move || -> Result<(Vec<u8>, Arrival)> {
        let deadline = Instant::now() + STEP;
        let mut stream = loop {
            if let Some(stream) = transfer.admit()? {
                break stream;
            }
            if Instant::now() > deadline {
                return Err("the guest did not connect for the save".into());
            }
            thread::sleep(Duration::from_micros(100));
        };
        let connected = Instant::now();
        stream
            .set_read_timeout(Some(STEP))
            .map_err(|e| e.to_string())?;
        let (mut bytes, mut buf) = (Vec::new(), vec![0; 1 << 16]);
        let mut first = None;
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    first.get_or_insert_with(Instant::now);
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("transfer: {e}")),
            }
            if bytes.len() as u64 > most {
                return Err(format!("transfer: the guest sends more than {most} bytes"));
            }
        }
        let last = Instant::now();
        let first = first.unwrap_or(last);
        Ok((
            bytes,
            Arrival {
                connected,
                first,
                last,
            },
        ))
    });
    let (body, _) = done(
        vm,
        &Request::Save {
            cell,
            host,
            track: true,
            since,
        },
    )?;
    let Body::Saved { export_id, .. } = body else {
        return Err(format!("a tracked `save` replied {body:?}"));
    };
    let (bytes, arrival) = received.join().map_err(|_| "the transfer panicked")??;
    Ok((bytes, export_id, arrival))
}

/// Loads `bytes` as a suspended cell; and when the guest connected for
/// them and when the host had written them all.
fn load(vm: &mut Vm, vmm: Vmm, bytes: Vec<u8>) -> Result<(u32, (Instant, Instant))> {
    let transfer = Transfer::new(vmm)?;
    let (host, size) = (transfer.host, bytes.len() as u64);
    let sent = thread::spawn(move || -> Result<(Instant, Instant)> {
        let deadline = Instant::now() + STEP;
        let mut stream = loop {
            if let Some(stream) = transfer.admit()? {
                break stream;
            }
            if Instant::now() > deadline {
                return Err("the guest did not connect for the load".into());
            }
            thread::sleep(Duration::from_micros(100));
        };
        let connected = Instant::now();
        stream
            .write_all(&bytes)
            .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
            .map_err(|e| format!("transfer: {e}"))?;
        Ok((connected, Instant::now()))
    });
    let (body, _) = done(
        vm,
        &Request::Load {
            size,
            template: false,
            host,
            placement: Placement::root(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        },
    )?;
    let sent = sent.join().map_err(|_| "the transfer panicked")??;
    match body {
        Body::Cell(cell) => Ok((cell, sent)),
        other => Err(format!("`load` replied {other:?}")),
    }
}

/// Writes `bytes` to `path`, into the page cache (no `fsync`, as
/// Firecracker's snapshots, design D12).
fn write(path: &Path, bytes: &[u8]) -> Result {
    std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Probe: the last sample of `name`.
fn last(samples: &Samples, name: &str) -> f64 {
    let of = samples.iter().find(|((n, _), _)| *n == name);
    of.and_then(|(_, v)| v.last().copied()).unwrap_or(-1.0)
}

/// Probe: a round beside a spinner, and what the kernel said held it.
fn probe(vm: &mut Vm, when: &str, samples: &Samples) {
    eprintln!(
        "PROBE {when}: save's wait {} us, load's wait {} us; save {} us, load {} us",
        last(samples, "file_save_cell_wait_us"),
        last(samples, "file_load_cell_wait_us"),
        last(samples, "file_save_busy_us"),
        last(samples, "file_load_busy_us")
    );
    let text = String::from_utf8_lossy(&std::mem::take(&mut vm.console)).into_owned();
    for line in text.lines().filter(|l| l.contains("PROBE-A away") && !l.contains("away 0 us")) {
        eprintln!("PROBE {when}: {line}");
    }
}
