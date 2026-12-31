//! Saves and loads go in parts, with cells running between them and other
//! requests answered (task 2.2 of `speed-up-snapshot-transfers`).

use super::{Event, Transfer, Vm, done, receive, run_options};
use crate::Result;
use crate::vmm::{Accel, Vmm};
use rhizo_control::{Body, Limits, Message, Placement, Request, Run};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Longest wait for a reply.
const WAIT: Duration = Duration::from_secs(60);
/// Longest a transfer whose client is gone may take to fail once its turn
/// comes: no time limit of its own.
const GONE_WAIT: Duration = Duration::from_secs(1);
/// How long free memory stays the same once it is all back.
const STILL: Duration = Duration::from_millis(300);
/// Saves after which free memory must be the same, one after the other, and
/// how many may be made to get there.
const SAME: usize = 3;
const SAVES: usize = 8;
/// The ballast a saved cell fills, in MiB: far more than the network holds
/// while the host reads nothing.
const BALLAST_MIB: &str = "16";
/// The VM's memory: room for the roots below and a file in flight.
const MEMORY_MIB: u32 = 512;

/// On 1 and 4 CPUs: the operator's `list` and `kill` are answered while a
/// save and a load wait for the host; the saved cell is resumed, forked
/// and killed meanwhile, and its file is the cell at the request; a load
/// whose parent or scope ended meanwhile is refused; and the memory a load
/// holds is given back on every way out.
pub(super) fn transfers_go_in_parts(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    for cpus in [1, 4] {
        let opts = run_options(accel, cpus, MEMORY_MIB);
        let vm = &mut Vm::start(vmm, kernel, opts, Stdio::null())?;
        let on = |e: String| format!("{cpus} CPUs: {e}");
        saves_lose_no_memory(vm, vmm).map_err(on)?;
        queue_keeps_the_operators_place(vm, vmm).map_err(on)?;
        load_in_parts(vm, vmm).map_err(on)?;
        a_loaded_cells_watcher_learns_of_its_end(vm, vmm).map_err(on)?;
        if cpus > 1 {
            moves_beside_watched_output(vm, vmm, cpus).map_err(on)?;
        }
    }
    Ok(())
}

/// Free memory ends up the same after [`SAME`] saves in a row, which a save
/// that loses a page never lets happen. Not after the first ones: the
/// kernel's heap keeps the pages its small blocks needed at their most, and
/// the timing of a save decides which one needs most. Less than a page lost
/// shows in the kernel's own tests of saves, which count every block.
fn saves_lose_no_memory(vm: &mut Vm, vmm: Vmm) -> Result {
    let mut seen = Vec::new();
    while seen.len() < SAVES {
        save_in_parts(vm, vmm)?;
        seen.push(settled(vm)?);
        if let Some(last) = seen.last_chunk::<SAME>()
            && last.iter().all(|free| *free == last[0])
        {
            return Ok(());
        }
    }
    Err(format!(
        "bytes free after each save, never settled: {seen:?}"
    ))
}

/// A cell of `ballast` that filled its memory, under `parent` (0: a root
/// that may have children).
fn ballast(vm: &mut Vm, parent: u32) -> Result<u32> {
    ballast_of(vm, parent, BALLAST_MIB)
}

/// [`ballast`] of `mib` MiB.
pub(super) fn ballast_of(vm: &mut Vm, parent: u32, mib: &str) -> Result<u32> {
    let request = Request::Run(Run {
        image: b"ballast".to_vec(),
        argv: [&b"ballast"[..], b"await", mib.as_bytes()]
            .map(<[u8]>::to_vec)
            .to_vec(),
        placement: Placement {
            parent,
            limits: Limits {
                memory: 64 << 20,
                cpu_ns: u64::MAX,
                sockets: 0,
                cells: if parent == 0 { 8 } else { 0 },
            },
            ..Placement::root()
        },
        ..Run::default()
    });
    let (Body::Cell(cell), _) = done(vm, &request)? else {
        return Err("`run` names no cell".into());
    };
    let watch = vm.submit(&Request::Output(cell))?;
    let mut said = Vec::new();
    while !String::from_utf8_lossy(&said).contains("filled") {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if f.id == watch => {
                if let Ok(Message::Output { data, .. }) = Message::decode(&f) {
                    said.extend(data);
                }
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("`ballast` did not fill its memory: {other:?}")),
        }
    }
    done(
        vm,
        &Request::Unwatch {
            id: watch,
            cells: Vec::from([cell]),
        },
    )?;
    Ok(cell)
}

/// The reply to request `id`, which the host has not had yet.
fn reply_to(vm: &mut Vm, id: u32) -> Result<Message> {
    loop {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if f.id == id => {
                return Message::decode(&f).map_err(|e| e.as_str().to_string());
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("no reply to request {id}: {other:?}")),
        }
    }
}

/// Bytes cells may still take.
fn free(vm: &mut Vm) -> Result<u64> {
    match done(vm, &Request::Stats)? {
        (Body::Stats(s), _) => Ok(s.memory_free),
        (other, _) => Err(format!("`stats` replied {other:?}")),
    }
}

/// Bytes that snapshots hold.
fn snapshots(vm: &mut Vm) -> Result<u64> {
    match done(vm, &Request::Stats)? {
        (Body::Stats(s), _) => Ok(s.snapshot_bytes),
        (other, _) => Err(format!("`stats` replied {other:?}")),
    }
}

/// [`free`] once nothing is about to come back: the connection of a
/// transfer that ended keeps its 128 KiB of buffers until the host's last
/// acknowledgement, moments after the reply.
fn settled(vm: &mut Vm) -> Result<u64> {
    let mut now = free(vm)?;
    let (start, mut since) = (Instant::now(), Instant::now());
    while since.elapsed() < STILL {
        if start.elapsed() > WAIT {
            return Err("free memory changes without end".into());
        }
        thread::sleep(STILL / 10);
        let next = free(vm)?;
        if next != now {
            (now, since) = (next, Instant::now());
        }
    }
    Ok(now)
}

/// Answered while a transfer waits for the host: `list`, and `kill` of a
/// cell of its own.
fn answered(vm: &mut Vm) -> Result {
    let Body::List(_) = done(vm, &Request::List)?.0 else {
        return Err("`list` replied no list".into());
    };
    let other = ballast(vm, 0)?;
    gone(vm, other)
}

/// Kills `cell` and forgets it, its budget back with its parent.
fn gone(vm: &mut Vm, cell: u32) -> Result {
    done(vm, &Request::Kill(cell))?;
    done(vm, &Request::Kill(cell)).map(drop)
}

/// A save whose host reads nothing until the cell was resumed, forked and
/// killed: the file is the one saved at once, and loads. Until it is sent,
/// `stats` counts the pages it is read from, which are free then.
fn save_in_parts(vm: &mut Vm, vmm: Vmm) -> Result {
    let cell = ballast(vm, 0)?;
    done(vm, &Request::Suspend(cell))?;
    let (at_once, _) = super::save(vm, vmm, cell)?;
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let (go, gate) = mpsc::channel::<()>();
    let got = thread::spawn(move || -> Result<Vec<u8>> {
        let stream = transfer.accept()?;
        let _ = gate.recv();
        receive(&stream, 1 << 30, WAIT)
    });
    let id = vm.submit(&Request::Save {
        cell,
        host,
        track: false,
        since: None,
    })?;
    // One more, whose client is gone before its turn: nobody listens at port 1,
    // and no program of this machine is given it, as it could be one just let go.
    let late = ballast(vm, 0)?;
    done(vm, &Request::Suspend(late))?;
    let mut host = Transfer::new(vmm)?.host;
    host.port = 1;
    let waits = vm.submit(&Request::Save {
        cell: late,
        host,
        track: false,
        since: None,
    })?;
    answered(vm)?;
    done(vm, &Request::Resume(cell))?;
    let fork = Request::Fork {
        cell,
        n: 1,
        placement: Placement::root(),
        watch: false,
    };
    let copy = match done(vm, &fork)?.0 {
        Body::Cell(c) => c,
        Body::Cells(c) => c.first().copied().ok_or("`fork` made no cell")?,
        other => return Err(format!("`fork` replied {other:?}")),
    };
    gone(vm, copy)?;
    gone(vm, cell)?;
    // The cell that waits has as much.
    let (held, ballast) = (snapshots(vm)?, 16 << 20);
    if held < 2 * ballast {
        return Err(format!(
            "{held} bytes of snapshots, with a save of a killed cell of {ballast} in progress"
        ));
    }
    let _ = go.send(());
    let Message::Done {
        body: Body::Bytes(n),
        ..
    } = reply_to(vm, id)?
    else {
        return Err("the save failed".into());
    };
    let t0 = Instant::now();
    if let Message::Done { .. } = reply_to(vm, waits)? {
        return Err("a save whose client is gone succeeded".into());
    }
    if t0.elapsed() > GONE_WAIT {
        return Err(format!(
            "a save whose client is gone failed after {:?}",
            t0.elapsed()
        ));
    }
    gone(vm, late)?;
    let bytes = got.join().map_err(|_| "the transfer panicked")??;
    if bytes.len() as u64 != n {
        return Err(format!(
            "the save said {n} bytes, the host got {}",
            bytes.len()
        ));
    }
    if bytes != at_once {
        return Err("the file is not the one saved at once".into());
    }
    let (loaded, _) = super::load(vm, vmm, bytes, false)?;
    done(vm, &Request::Resume(loaded))?;
    gone(vm, loaded)
}

/// The watcher of a loaded cell that is killed before it is resumed learns
/// of its end, and requests are answered after it: for the operator, and for
/// a client scoped to the cell it was loaded below, which may save or not.
fn a_loaded_cells_watcher_learns_of_its_end(vm: &mut Vm, vmm: Vmm) -> Result {
    let cell = ballast_of(vm, 0, "2")?;
    done(vm, &Request::Suspend(cell))?;
    let (file, _) = super::save(vm, vmm, cell)?;
    gone(vm, cell)?;
    for save in [None, Some(false), Some(true)] {
        let on = |e: String| format!("scoped, saves {save:?}: {e}");
        let root = ballast_of(vm, 0, "2")?;
        let asks = |request| match save {
            None => request,
            Some(save) => Request::Scoped {
                root,
                save,
                request: Box::new(request),
            },
        };
        let transfer = Transfer::new(vmm)?;
        let load = asks(Request::Load {
            size: file.len() as u64,
            template: false,
            host: transfer.host,
            placement: Placement {
                parent: root,
                limits: Limits {
                    memory: 32 << 20,
                    cpu_ns: u64::MAX,
                    sockets: 0,
                    cells: 0,
                },
                ..Placement::root()
            },
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        });
        let sent = transfer.send(file.clone());
        let Body::Cell(loaded) = done(vm, &load).map_err(on)?.0 else {
            return Err(on("`load` names no cell".into()));
        };
        sent.join().map_err(|_| "the transfer panicked")??;
        let watch = vm.submit(&asks(Request::Output(loaded)))?;
        let kill = vm.submit(&asks(Request::Kill(loaded)))?;
        let (mut killed, mut told) = (false, false);
        while !(killed && told) {
            match vm.next(WAIT) {
                Some(Event::Frame(f)) if f.id == watch || f.id == kill => {
                    match Message::decode(&f) {
                        Ok(Message::Done { .. }) => killed |= f.id == kill,
                        Ok(Message::Ended { cell, .. }) if cell == loaded => told = true,
                        other => return Err(on(format!("watched and killed: {other:?}"))),
                    }
                }
                Some(Event::Frame(f)) => vm.keep_audit(&f),
                Some(Event::Text(t)) => vm.console.extend(t),
                other => {
                    let why = format!("killed {killed}, its watcher told {told}, then {other:?}");
                    return Err(on(why));
                }
            }
        }
        done(vm, &Request::List).map_err(on)?;
        gone(vm, root)?;
    }
    Ok(())
}

/// How the host ends a load it was asked for.
#[derive(Debug, Clone, Copy)]
enum End {
    /// All its bytes, after the load's parent was killed.
    ParentGone,
    /// All its bytes, after the root of the scope that asked was killed.
    ScopeGone,
    /// Half of them, then it closes.
    Cut,
}

/// Loads whose host sends nothing until the operator was answered, each
/// ended one way: refused, and the memory it held given back.
fn load_in_parts(vm: &mut Vm, vmm: Vmm) -> Result {
    // A file to load: a suspended cell's.
    let cell = ballast(vm, 0)?;
    done(vm, &Request::Suspend(cell))?;
    let (file, _) = super::save(vm, vmm, cell)?;
    gone(vm, cell)?;
    for end in [End::ParentGone, End::ScopeGone, End::Cut] {
        let on = |e: String| format!("{end:?}: {e}");
        let before = settled(vm)?;
        let parent = ballast(vm, 0)?;
        let held = free(vm)?;
        let transfer = Transfer::new(vmm)?;
        let (host, size) = (transfer.host, file.len() as u64);
        let (go, gate) = mpsc::channel::<()>();
        let bytes = match end {
            End::Cut => file[..file.len() / 2].to_vec(),
            _ => file.clone(),
        };
        let sent = thread::spawn(move || -> Result {
            let mut stream = transfer.accept()?;
            let _ = gate.recv();
            stream
                .write_all(&bytes)
                .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
                .map_err(|e| format!("transfer: {e}"))
        });
        let load = Request::Load {
            size,
            template: false,
            host,
            placement: Placement {
                parent,
                limits: Limits {
                    memory: 32 << 20,
                    cpu_ns: u64::MAX,
                    sockets: 0,
                    cells: 0,
                },
                ..Placement::root()
            },
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        };
        let load = match end {
            End::ScopeGone => Request::Scoped {
                root: parent,
                save: true,
                request: Box::new(load),
            },
            _ => load,
        };
        let id = vm.submit(&load)?;
        answered(vm).map_err(on)?;
        let during = free(vm)?;
        if during + size > held {
            return Err(on(format!(
                "{during} bytes free while a load of {size} holds its room, {held} before"
            )));
        }
        if !matches!(end, End::Cut) {
            gone(vm, parent).map_err(on)?;
        }
        let _ = go.send(());
        if let Message::Done { .. } = reply_to(vm, id).map_err(on)? {
            return Err(on("the load was not refused".into()));
        }
        sent.join()
            .map_err(|_| "the transfer panicked")?
            .map_err(on)?;
        if matches!(end, End::Cut) {
            gone(vm, parent).map_err(on)?;
        }
        let after = settled(vm)?;
        if after != before {
            return Err(on(format!(
                "{after} bytes free after the load, {before} before"
            )));
        }
    }
    Ok(())
}

/// A save goes on while a cell for each CPU computes and prints and is
/// watched: the kernel ends a run of cells for new output, so after each
/// slice of the boot CPU, and a transfer without its part in each run
/// stalls.
fn moves_beside_watched_output(vm: &mut Vm, vmm: Vmm, cpus: u32) -> Result {
    let saved = ballast_of(vm, 0, "2")?;
    done(vm, &Request::Suspend(saved))?;
    let loud = Request::Run(Run {
        image: b"spin".to_vec(),
        argv: Vec::from([b"spin".to_vec(), b"loud".to_vec()]),
        ..Run::default()
    });
    let mut cells = Vec::from([saved]);
    for _ in 0..cpus {
        let (Body::Cell(cell), _) = done(vm, &loud)? else {
            return Err("`run` names no cell".into());
        };
        done(vm, &Request::Output(cell))?;
        cells.push(cell);
    }
    super::save(vm, vmm, saved).map_err(|e| format!("beside watched output: {e}"))?;
    cells.into_iter().try_for_each(|cell| gone(vm, cell))
}

/// Three scopes take the places scoped transfers may wait in; a fourth is
/// refused at once, and the operator's save still waits, and goes before
/// theirs.
fn queue_keeps_the_operators_place(vm: &mut Vm, vmm: Vmm) -> Result {
    let suspended = |vm: &mut Vm| -> Result<u32> {
        let cell = ballast_of(vm, 0, "2")?;
        done(vm, &Request::Suspend(cell))?;
        Ok(cell)
    };
    let save = |cell, host| Request::Save {
        cell,
        host,
        track: false,
        since: None,
    };
    let scoped = |cell, host| Request::Scoped {
        root: cell,
        save: true,
        request: Box::new(save(cell, host)),
    };
    // The first moves while its host reads nothing.
    let first = suspended(vm)?;
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let (go, gate) = mpsc::channel::<()>();
    let got = thread::spawn(move || -> Result<Vec<u8>> {
        let stream = transfer.accept()?;
        let _ = gate.recv();
        receive(&stream, 1 << 30, WAIT)
    });
    let mut ids = vec![vm.submit(&save(first, host))?];
    let mut cells = vec![first];
    let mut receivers = Vec::new();
    for _ in 0..3 {
        let cell = suspended(vm)?;
        let transfer = Transfer::new(vmm)?;
        let host = transfer.host;
        receivers.push(transfer.receive(1 << 30));
        ids.push(vm.submit(&scoped(cell, host))?);
        cells.push(cell);
    }
    let last = suspended(vm)?;
    cells.push(last);
    let refused = match vm.call(&scoped(last, Transfer::new(vmm)?.host))?.0 {
        Message::Failed { error, .. } => error,
        other => return Err(format!("a fourth scope's save was not refused: {other:?}")),
    };
    if refused != rhizo_control::Error::Full {
        return Err(format!(
            "a fourth scope's save was refused with {refused:?}"
        ));
    }
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    receivers.push(transfer.receive(1 << 30));
    let operator = vm.submit(&save(last, host))?;
    let _ = go.send(());
    // The replies, in the order they come.
    let mut order = Vec::new();
    while order.len() < 5 {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if f.id == operator || ids.contains(&f.id) => {
                if !matches!(Message::decode(&f), Ok(Message::Done { .. })) {
                    return Err(format!("save {} failed: {:?}", f.id, Message::decode(&f)));
                }
                order.push(f.id);
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("not every save was answered: {other:?}")),
        }
    }
    let expected = [ids[0], operator, ids[1], ids[2], ids[3]];
    if order != expected {
        return Err(format!(
            "saves answered in the order {order:?}, not {expected:?}"
        ));
    }
    got.join().map_err(|_| "the transfer panicked")??;
    for r in receivers {
        r.join().map_err(|_| "the transfer panicked")??;
    }
    for cell in cells {
        gone(vm, cell)?;
    }
    Ok(())
}
