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
use std::path::Path;
use std::process::Stdio;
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
        for _ in 0..SAMPLES {
            round(&mut vm, vmm, mib, &mut expected, dir, &mut samples)?;
        }
        vm.shutdown();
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
    let (bytes, export_id) = save(vm, vmm, cell, None)?;
    write(&whole, &bytes)?;
    add(samples, "file_suspend_us", "us", micros(t0));
    add(samples, "file_snapshot_bytes", "bytes", bytes.len() as f64);

    done(vm, &Request::Resume(cell))?;
    check(expected, ask(vm, cell, &mut out)?)?;
    let diff = dir.join("diff.rhz");
    let t0 = Instant::now();
    done(vm, &Request::Suspend(cell))?;
    let (bytes, _) = save(vm, vmm, cell, Some(export_id))?;
    write(&diff, &bytes)?;
    add(samples, "file_diff_us", "us", micros(t0));
    add(samples, "file_diff_bytes", "bytes", bytes.len() as f64);
    forget(vm, cell)?;

    let t0 = Instant::now();
    let bytes =
        std::fs::read(&whole).map_err(|e| format!("cannot read {}: {e}", whole.display()))?;
    let loaded = load(vm, vmm, bytes)?;
    done(vm, &Request::Resume(loaded))?;
    done(vm, &Request::Output(loaded))?;
    let mut out = Vec::new();
    check(expected, ask(vm, loaded, &mut out)?)?;
    add(samples, "file_resume_us", "us", micros(t0));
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

/// The snapshot of suspended `cell`, tracked from now on, or a diff since
/// the tracked save `since`; and the export id of this save.
fn save(vm: &mut Vm, vmm: Vmm, cell: u32, since: Option<u64>) -> Result<(Vec<u8>, u64)> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let received = transfer.receive(u64::from(MEMORY_MIB) << 20);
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
    let bytes = received.join().map_err(|_| "the transfer panicked")??;
    Ok((bytes, export_id))
}

/// Loads `bytes` as a suspended cell.
fn load(vm: &mut Vm, vmm: Vmm, bytes: Vec<u8>) -> Result<u32> {
    let transfer = Transfer::new(vmm)?;
    let (host, size) = (transfer.host, bytes.len() as u64);
    let sent = transfer.send(bytes);
    let (body, _) = done(
        vm,
        &Request::Load {
            size,
            template: false,
            host,
            placement: Placement::root(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
        },
    )?;
    sent.join().map_err(|_| "the transfer panicked")??;
    match body {
        Body::Cell(cell) => Ok(cell),
        other => Err(format!("`load` replied {other:?}")),
    }
}

/// Writes `bytes` to `path`, into the page cache (no `fsync`, as
/// Firecracker's snapshots, design D12).
fn write(path: &Path, bytes: &[u8]) -> Result {
    std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}
