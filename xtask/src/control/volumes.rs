//! The control kernel's side of volumes (task 4.2 of `add-volumes`), asked
//! in frames on a store of its own.

use super::{Event, Result, Vm, done, run_options, saved_by};
use crate::vmm::{self, Accel, Vmm};
use rhizo_control::audit::Kind;
use rhizo_control::rights;
use rhizo_control::{
    Body, Error, Grantable, Held, Limits, Message, Placement, Request, Run, VolumeBind,
    VolumeGrant, VolumeInfo, VolumeShape,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const SHAPE: VolumeShape = VolumeShape {
    blocks: 1024,
    files: 64,
    cache: 256,
};
const WAIT: Duration = Duration::from_secs(60);

/// The store's file, removed with this.
struct Store(PathBuf);

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `what`, not one of the frames, texts and records that other requests
/// bring.
fn next(vm: &mut Vm, mine: &[u32]) -> Result<(u32, Message)> {
    loop {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if mine.contains(&f.id) => {
                let message = Message::decode(&f).map_err(|e| format!("{e:?}"))?;
                return Ok((f.id, message));
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("no reply: {other:?}")),
        }
    }
}

fn refused(vm: &mut Vm, request: &Request, error: Error, why: &str) -> Result {
    match vm.call(request)?.0 {
        Message::Failed {
            error: e, message, ..
        } if e == error && String::from_utf8_lossy(&message).contains(why) => Ok(()),
        other => Err(format!(
            "{request:?}: not {error:?} with `{why}`, but {other:?}"
        )),
    }
}

/// A place under `parent` with limits, `cells` descendants among them.
fn placed(parent: u32, mib: u64, cells: u32) -> Placement {
    Placement {
        parent,
        limits: Limits {
            memory: mib << 20,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        },
        ..Placement::root()
    }
}

/// Runs the program `volume` in `mode`, with the volume named at `/v` from
/// its start, to write there or not; the cell and its watch.
fn run(vm: &mut Vm, mode: &str, volume: Option<(&str, bool)>) -> Result<(u32, u32)> {
    let id = vm.next_id;
    let grant = |(name, write): (&str, bool)| VolumeGrant {
        name: name.into(),
        at: b"/v".to_vec(),
        write,
    };
    let request = Request::Run(Run {
        image: b"volume".to_vec(),
        argv: ["volume", mode].map(|a| a.as_bytes().to_vec()).to_vec(),
        volumes: volume.map(grant).into_iter().collect(),
        watch: true,
        placement: placed(0, 64, 1),
        ..Run::default()
    });
    match done(vm, &request)?.0 {
        Body::Cell(cell) => Ok((cell, id)),
        other => Err(format!("`run` gave {other:?}")),
    }
}

/// Reads what watch `id` streams until it has `what`.
fn says(vm: &mut Vm, id: u32, what: &str) -> Result {
    let mut said = String::new();
    while !said.contains(what) {
        match next(vm, &[id])?.1 {
            Message::Output { data, .. } => said += &String::from_utf8_lossy(&data),
            other => return Err(format!("not `{what}` but `{said}`, then {other:?}")),
        }
    }
    Ok(())
}

fn volumes(vm: &mut Vm) -> Result<Vec<VolumeInfo>> {
    match done(vm, &Request::Volumes)?.0 {
        Body::Volumes(all) => Ok(all),
        other => Err(format!("`volumes` gave {other:?}")),
    }
}

/// Tells `cell`, which waits for it, to go on; it then says `what`.
fn goes_on(vm: &mut Vm, cell: u32, what: &str) -> Result {
    let watch = vm.submit(&Request::Output(cell))?;
    let file = Request::WriteFile {
        cell,
        path: b"/go".to_vec(),
        data: Vec::new(),
    };
    let go = vm.submit(&file)?;
    let mut said = String::new();
    while !said.contains(what) {
        match next(vm, &[watch, go])? {
            (id, Message::Done { .. }) if id == go || said.is_empty() => {}
            (_, Message::Output { data, .. }) => said += &String::from_utf8_lossy(&data),
            other => return Err(format!("not `{what}` but `{said}`, then {other:?}")),
        }
    }
    Ok(())
}

fn create(name: &str, shape: VolumeShape) -> Request {
    Request::VolumeCreate {
        name: name.into(),
        shape,
    }
}

/// Loads `file`, under cell `parent` (0: a root), with volume `name` for the
/// label `label`.
fn load(
    vm: &mut Vm,
    (vmm, file): (Vmm, &[u8]),
    parent: u32,
    (label, name): (&str, &str),
) -> Result<Message> {
    let transfer = super::Transfer::new(vmm)?;
    let (host, size) = (transfer.host, file.len() as u64);
    let sent = transfer.send(file.to_vec());
    let reply = vm.call(&Request::Load {
        size,
        template: false,
        host,
        placement: match parent {
            0 => Placement::root(),
            parent => placed(parent, 16, 0),
        },
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::from([VolumeBind {
            label: label.into(),
            name: name.into(),
            write: true,
        }]),
    })?;
    let sent = sent.join().map_err(|_| "the transfer panicked")?;
    sent.map_err(|e| format!("{e}, and the reply {reply:?}"))?;
    Ok(reply.0)
}

fn loaded(vm: &mut Vm, file: (Vmm, &[u8]), parent: u32, name: &str) -> Result<u32> {
    match load(vm, file, parent, ("data", name))? {
        Message::Done {
            body: Body::Cell(cell),
            ..
        } => Ok(cell),
        other => Err(format!("not loaded: {other:?}")),
    }
}

/// Specs `control-plane` ("Volume commands", "Giving a cell a volume") and
/// `volumes` ("Volumes outlive cells and the VM").
pub(super) fn check(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let path = crate::tools::dir()?.join(format!("store-{}.img", std::process::id()));
    let store = Store(path);
    std::fs::File::create(&store.0)
        .and_then(|f| f.set_len(64 << 20))
        .map_err(|e| format!("{}: {e}", store.0.display()))?;
    let path: &'static Path = Box::leak(store.0.clone().into_boxed_path());
    let boot = || {
        let opts = vmm::RunOptions {
            store: Some(path),
            ..run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB)
        };
        Vm::start(vmm, kernel, opts, Stdio::null())
    };
    let mut vm = boot()?;
    life(&mut vm)?;
    let file = saved_and_loaded(&mut vm, vmm)?;
    // Killed: what a cell made durable is there.
    drop(vm);
    let mut vm = boot()?;
    let (_, watch) = run(&mut vm, "find", Some(("data", false)))?;
    says(&mut vm, watch, "found")?;
    let (_, watch) = run(&mut vm, "keep", Some(("data", true)))?;
    says(&mut vm, watch, "kept")?;
    // Powered off: so is what a cell changed last.
    done(&mut vm, &create("late", SHAPE))?;
    let (_, watch) = run(&mut vm, "change", Some(("late", true)))?;
    says(&mut vm, watch, "changed")?;
    done(&mut vm, &Request::Shutdown)?;
    drop(vm);
    let mut vm = boot()?;
    let (_, watch) = run(&mut vm, "find", Some(("late", false)))?;
    says(&mut vm, watch, "found")?;
    // The file saved in the first VM: its volume changed since.
    let cell = loaded(&mut vm, (vmm, &file), 0, "data")?;
    match done(&mut vm, &Request::Resume(cell))?.0 {
        Body::Newer { cells, volumes } if cells == [cell] && volumes == [b"data"] => {}
        other => return Err(format!("a volume that changed since, unnamed: {other:?}")),
    }
    goes_on(&mut vm, cell, "loaded")
}

/// Volumes made, granted, refused, revoked and removed.
fn life(vm: &mut Vm) -> Result {
    if !volumes(vm)?.is_empty() {
        return Err("a new store holds volumes".into());
    }
    done(vm, &create("data", SHAPE))?;
    done(vm, &create("other", SHAPE))?;
    refused(vm, &create("data", SHAPE), Error::Invalid, "exists")?;
    let nothing = VolumeShape::default();
    refused(vm, &create("none", nothing), Error::Invalid, "a size")?;
    let remove = |name: &str| Request::VolumeRemove(name.into());
    refused(vm, &remove("none"), Error::Invalid, "no such volume")?;
    let info = |name: &str| VolumeInfo {
        name: name.into(),
        shape: SHAPE,
        held: None,
    };
    let made = volumes(vm)?;
    if made != [info("data"), info("other")] {
        return Err(format!("the volumes made: {made:?}"));
    }

    // From the first instruction, to write and to read alone.
    let (_, watch) = run(vm, "keep", Some(("data", true)))?;
    says(vm, watch, "kept")?;
    let (_, watch) = run(vm, "find", Some(("data", false)))?;
    says(vm, watch, "found")?;

    // To a running cell, which waits for it.
    let (cell, watch) = run(vm, "rounds", None)?;
    let grant = |name: &str, label: &str, rights| Request::Grant {
        to: cell,
        object: Grantable::Volume {
            name: name.into(),
            at: b"/v".to_vec(),
        },
        rights,
        label: label.into(),
    };
    let none = grant("none", "l", rights::READ);
    refused(vm, &none, Error::Invalid, "no such volume")?;
    let blind = grant("data", "l", rights::WRITE);
    refused(vm, &blind, Error::Invalid, "`read`")?;
    // Several at once: each is answered, whatever the others wait for. The
    // second one's label is taken by then.
    let ids = [
        vm.submit(&grant("data", "l", rights::VOLUME))?,
        vm.submit(&grant("other", "l", rights::READ))?,
        vm.submit(&Request::Volumes)?,
        vm.submit(&Request::Stats)?,
    ];
    let mut replies = std::collections::HashMap::new();
    let (mut said, all) = (String::new(), [&ids[..], &[watch]].concat());
    while replies.len() < ids.len() || !said.contains("going") {
        match next(vm, &all)? {
            (id, Message::Output { data, .. }) if id == watch => {
                said += &String::from_utf8_lossy(&data);
            }
            (id, reply) => {
                replies.insert(id, reply);
            }
        }
    }
    let row = match (&replies[&ids[0]], &replies[&ids[1]]) {
        (
            Message::Done {
                body: Body::Grants(rows),
                ..
            },
            Message::Failed { .. },
        ) if rows.len() == 1 => rows[0].clone(),
        other => return Err(format!("one volume granted, and one refused: {other:?}")),
    };
    let held: Vec<_> = volumes(vm)?.into_iter().map(|v| v.held).collect();
    if !matches!(row.object, Held::Volume(v) if held == [Some(v), None]) {
        return Err(format!("granted {row:?}, held as {held:?}"));
    }
    match done(vm, &Request::Grants(cell))?.0 {
        Body::Grants(all) if all == [row.clone()] => {}
        other => return Err(format!("granted {row:?}, listed {other:?}")),
    }
    refused(vm, &remove("data"), Error::Invalid, "a cell holds it")?;
    done(vm, &Request::Revoke(row.id))?;
    says(vm, watch, "eio")?;
    // It waits for the last commit, asked for as the grant went.
    done(vm, &remove("data"))?;
    done(vm, &remove("other"))?;
    if !volumes(vm)?.is_empty() {
        return Err("the volumes removed are listed".into());
    }
    done(vm, &create("data", SHAPE))?;
    let (_, watch) = run(vm, "keep", Some(("data", true)))?;
    says(vm, watch, "kept")?;

    let records = super::records_of(vm, Kind::Volume)?;
    let expected = ["made", "made", "removed", "removed", "made"];
    let told = |(r, e): (&String, &&str)| r.contains(e);
    if records.len() != expected.len() || !records.iter().zip(&expected).all(told) {
        return Err(format!("audited {records:?}"));
    }
    Ok(())
}

/// A cell saved with its volume, and loaded with it bound: its file.
fn saved_and_loaded(vm: &mut Vm, vmm: Vmm) -> Result<Vec<u8>> {
    let (cell, watch) = run(vm, "across", Some(("data", true)))?;
    says(vm, watch, "ready")?;
    done(vm, &Request::Suspend(cell))?;
    // What it changed is durable before a byte leaves.
    let (file, ..) = saved_by(vm, vmm, |host| Request::Save {
        cell,
        host,
        track: false,
        since: None,
    })??;
    let (tree, ..) = saved_by(vm, vmm, |host| Request::SaveTree { cell, host })??;
    done(vm, &Request::Kill(cell))?;

    match load(vm, (vmm, &file), 0, ("none", "data"))? {
        Message::Failed {
            error: Error::Invalid,
            ..
        } => {}
        other => return Err(format!("a label not recorded, bound: {other:?}")),
    }
    done(vm, &create("other", SHAPE))?;
    let wrong = loaded(vm, (vmm, &file), 0, "other")?;
    let recorded = "not the volume the snapshot records";
    refused(vm, &Request::Resume(wrong), Error::Invalid, recorded)?;
    // A client of a scope that has the cell cannot take what the host bound.
    let (top, _) = run(vm, "missing", None)?;
    let right = loaded(vm, (vmm, &file), top, "data")?;
    let scoped = Request::Scoped {
        root: top,
        save: true,
        request: Box::new(Request::Resume(right)),
    };
    refused(vm, &scoped, Error::Denied, "volumes are the host's")?;
    match done(vm, &Request::Resume(right))?.0 {
        Body::None => {}
        other => return Err(format!("a volume as it was, named: {other:?}")),
    }
    goes_on(vm, right, "loaded")?;

    done(vm, &Request::Kill(top))?;
    // From a bundle, and from a template's file.
    match load(vm, (vmm, &tree), 0, ("data", "data"))? {
        // The cell above committed once more, with its `fsync`.
        Message::Done {
            body: Body::Newer { cells, .. },
            ..
        } if cells.len() == 1 => goes_on(vm, cells[0], "loaded")?,
        other => return Err(format!("a bundle, its volume bound: {other:?}")),
    }
    let (cell, watch) = run(vm, "across", Some(("data", true)))?;
    says(vm, watch, "ready")?;
    done(vm, &Request::Freeze(cell))?;
    let (frozen, _) = super::save(vm, vmm, cell)?;
    done(vm, &Request::Kill(cell))?;
    let cell = loaded(vm, (vmm, &frozen), 0, "data")?;
    done(vm, &Request::Resume(cell))?;
    goes_on(vm, cell, "loaded")?;
    done(vm, &Request::VolumeRemove(b"other".to_vec()))?;
    Ok(file)
}
