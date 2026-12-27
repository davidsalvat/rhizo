//! The control kernel's side of volumes (task 4.2 of `add-volumes`), asked
//! in frames on a store of its own.

use super::{Event, Result, Slow, Transfer, Vm, done, run_options, saved_by, vsock_required};
use crate::report;
use crate::vmm::{self, Accel, Vmm};
use rhizo_control::audit::Kind;
use rhizo_control::rights;
use rhizo_control::{
    Body, Error, Grantable, Held, Limits, Message, Placement, Request, Run, VolumeBind,
    VolumeGrant, VolumeInfo, VolumeShape,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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
        placement: placed(0, 32, 1),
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
    let on = |store| vmm::RunOptions {
        store: Some(store),
        ..run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB)
    };
    let boot = || Vm::start(vmm, kernel, on(path), Stdio::null());
    let mut vm = boot()?;
    life(&mut vm)?;
    refused_beside_another(&mut vm)?;
    let (file, tree) = saved_and_loaded(&mut vm, vmm)?;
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
    goes_on(&mut vm, cell, "loaded")?;
    done(&mut vm, &Request::Kill(cell))?;
    refused_beside_a_load(&mut vm, vmm, &tree)?;
    load_cut(&mut vm, vmm, &file)?;
    drop(vm);
    let vm = Vm::boot(vmm, kernel, on(path), Stdio::null())?;
    connection_ends(vm, (vmm, accel), &file)?;
    if vmm.id().starts_with("qemu") {
        // QEMU's options after the file's name: two requests a second, and
        // one byte, which is spent before the VM starts.
        let throttled = |how| -> &'static Path {
            let disk = format!("{},throttling.{how}", path.display());
            Box::leak(PathBuf::from(disk).into_boxed_path())
        };
        let slow = on(throttled("iops-total=2"));
        let mut vm = Vm::start(vmm, kernel, slow, Stdio::null())?;
        load_loses_its_volume(&mut vm, vmm, &tree)?;
        slow_disk(&mut vm, vmm)?;
        drop(vm);
        let silent = on(throttled("bps-total=1"));
        silent_disk(&mut Vm::start(vmm, kernel, silent, Stdio::null())?)?;
    }
    Ok(())
}

fn grant(to: u32, name: &str, label: &str, rights: u16) -> Request {
    Request::Grant {
        to,
        object: Grantable::Volume {
            name: name.into(),
            at: b"/v".to_vec(),
        },
        rights,
        label: label.into(),
    }
}

fn remove(name: &str) -> Request {
    Request::VolumeRemove(name.into())
}

/// The replies to `ids`, in the order they come, each with its time after
/// this is called.
fn replies(vm: &mut Vm, ids: &[u32]) -> Result<Vec<(u32, Message, Duration)>> {
    let (from, mut all) = (Instant::now(), Vec::new());
    while all.len() < ids.len() {
        let (id, reply) = next(vm, ids)?;
        all.push((id, reply, from.elapsed()));
    }
    Ok(all)
}

/// Two requests wait for one volume, and the first is refused once it is
/// attached: the second gets it.
fn refused_beside_another(vm: &mut Vm) -> Result {
    done(vm, &create("spare", SHAPE))?;
    let (cell, _) = run(vm, "missing", None)?;
    let blind = vm.submit(&grant(cell, "spare", "blind", rights::WRITE))?;
    let good = vm.submit(&grant(cell, "spare", "good", rights::VOLUME))?;
    for (id, reply, _) in replies(vm, &[blind, good])? {
        if matches!(reply, Message::Done { .. }) != (id == good) {
            return Err(format!(
                "two grants of one volume, the first refused: {reply:?}"
            ));
        }
    }
    refused(vm, &remove("spare"), Error::Invalid, "a cell holds it")?;
    done(vm, &Request::Kill(cell))?;
    done(vm, &remove("spare")).map(drop)
}

/// The load of a file of `size` bytes with volume `name` for its label.
fn load_with(name: &str, size: usize, host: rhizo_control::Host) -> Request {
    Request::Load {
        size: size as u64,
        template: false,
        host,
        placement: Placement::root(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::from([VolumeBind {
            label: b"data".to_vec(),
            name: name.into(),
            write: true,
        }]),
    }
}

/// A request on the volume of a load that moves, of bundle `tree`, is
/// refused: the load still gives it to its cell.
fn refused_beside_a_load(vm: &mut Vm, vmm: Vmm, tree: &[u8]) -> Result {
    let (cell, _) = run(vm, "missing", None)?;
    let transfer = Transfer::new(vmm)?;
    let load = vm.submit(&load_with("data", tree.len(), transfer.host))?;
    let mut stream = transfer.accept()?;
    let blind = grant(cell, "data", "blind", rights::WRITE);
    refused(vm, &blind, Error::Invalid, "`read`")?;
    // Not detached a little later either.
    thread::sleep(Duration::from_millis(500));
    stream
        .write_all(tree)
        .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
        .map_err(|e| format!("transfer: {e}"))?;
    match next(vm, &[load])?.1 {
        Message::Done {
            body: Body::Newer { cells, .. },
            ..
        } if cells.len() == 1 => goes_on(vm, cells[0], "loaded")?,
        other => return Err(format!("a load beside a refusal: {other:?}")),
    }
    done(vm, &Request::Kill(cell)).map(drop)
}

/// A load whose host closes halfway leaves its volume attached to nobody,
/// and the memory as it was.
fn load_cut(vm: &mut Vm, vmm: Vmm, file: &[u8]) -> Result {
    done(vm, &create("spare", SHAPE))?;
    let free = |vm: &mut Vm| match done(vm, &Request::Stats)?.0 {
        Body::Stats(s) => Ok(s.memory_free),
        other => Err(format!("`stats` gave {other:?}")),
    };
    let before = free(vm)?;
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let sent = transfer.send(file[..file.len() / 2].to_vec());
    match vm.call(&load_with("spare", file.len(), host))?.0 {
        Message::Failed { .. } => {}
        other => return Err(format!("half a file, loaded: {other:?}")),
    }
    sent.join().map_err(|_| "the transfer panicked")??;
    // It waits for the last commit; refused if the volume were still there.
    done(vm, &remove("spare"))?;
    match free(vm)? {
        after if after == before => Ok(()),
        after => Err(format!(
            "{after} bytes free after a load cut, {before} before"
        )),
    }
}

/// The same for a load whose request's connection ends.
fn connection_ends(mut vm: Vm, (vmm, accel): (Vmm, Accel), file: &[u8]) -> Result {
    let (Some(on), Some(secret)) = (vm.vsock, vm.secret()) else {
        if vsock_required(vmm, accel) {
            return Err(format!(
                "no vsock on a CI runner that has it: {}",
                vm.channel
            ));
        }
        report::text(
            "[xtask] control: SKIPPED a load with a volume whose connection ends: it needs a vsock",
        );
        return Ok(());
    };
    let mut host = Slow::connect(&vm, on, &secret)?;
    let body = |host: &mut Slow, id| match host.reply(id)? {
        Message::Done { body, .. } => Ok(body),
        other => Err(format!("refused: {other:?}")),
    };
    // The first load of a VM leaves tables that grew, which later ones use:
    // one whole, before what is free is compared.
    let id = vm.submit(&create("spare", SHAPE))?;
    body(&mut host, id)?;
    let transfer = Transfer::new(vmm)?;
    let to = transfer.host;
    let sent = transfer.send(file.to_vec());
    let id = vm.submit(&load_with("spare", file.len(), to))?;
    let Body::Cell(cell) = body(&mut host, id)? else {
        return Err("the first load gave no cell".into());
    };
    sent.join().map_err(|_| "the transfer panicked")??;
    for request in [Request::Kill(cell), remove("spare")] {
        let id = vm.submit(&request)?;
        body(&mut host, id)?;
    }
    let id = vm.submit(&create("spare", SHAPE))?;
    body(&mut host, id)?;
    let id = vm.submit(&Request::Stats)?;
    let Body::Stats(before) = body(&mut host, id)? else {
        return Err("`stats` gave none".into());
    };
    let transfer = Transfer::new(vmm)?;
    vm.submit(&load_with("spare", file.len(), transfer.host))?;
    let mut stream = transfer.accept()?;
    stream
        .write_all(&file[..file.len() / 2])
        .map_err(|e| format!("transfer: {e}"))?;
    // Both halves of the connection: `vm` holds the one it writes to.
    vm.stdin.close();
    drop(host);
    let mut host = Slow::connect(&vm, on, &secret)?;
    let id = vm.submit(&remove("spare"))?;
    body(&mut host, id)?;
    let id = vm.submit(&Request::Stats)?;
    match body(&mut host, id)? {
        Body::Stats(after) if after.memory_free == before.memory_free => Ok(()),
        other => Err(format!("{before:?} before the load, {other:?} after")),
    }
}

/// On a disk that answers two requests a second: a load of `tree` that has
/// its volume waits for a save that moves, and loses it to another request
/// while the store makes a volume: all are answered.
fn load_loses_its_volume(vm: &mut Vm, vmm: Vmm, tree: &[u8]) -> Result {
    let big = super::parts::ballast_of(vm, 0, "2")?;
    done(vm, &Request::Suspend(big))?;
    let (cell, _) = run(vm, "missing", None)?;
    let (to, from) = (Transfer::new(vmm)?, Transfer::new(vmm)?);
    // The load waits for the attach, so the save goes first.
    let load = vm.submit(&load_with("data", tree.len(), from.host))?;
    let save = vm.submit(&Request::Save {
        cell: big,
        host: to.host,
        track: false,
        since: None,
    })?;
    let stream = to.accept()?;
    let make = vm.submit(&create("more", SHAPE))?;
    let blind = vm.submit(&grant(cell, "data", "blind", rights::WRITE))?;
    match &replies(vm, &[make, blind])?[..] {
        [
            (id, Message::Failed { .. }, _),
            (_, Message::Done { .. }, _),
        ] if *id == blind => {}
        other => return Err(format!("a volume made beside a refusal: {other:?}")),
    }
    // Room for the cell to load.
    done(vm, &Request::Kill(cell))?;
    let got = thread::spawn(move || super::receive(&stream, 1 << 30, WAIT));
    let sent = from.send(tree.to_vec());
    let loaded = match &replies(vm, &[save, load])?[..] {
        [
            (id, Message::Done { .. }, _),
            (
                _,
                Message::Done {
                    body: Body::Newer { cells, .. },
                    ..
                },
                _,
            ),
        ] if *id == save && cells.len() == 1 => cells[0],
        other => return Err(format!("a load that lost its volume: {other:?}")),
    };
    got.join().map_err(|_| "the transfer panicked")??;
    sent.join().map_err(|_| "the transfer panicked")??;
    for cell in [big, loaded] {
        done(vm, &Request::Kill(cell))?;
    }
    Ok(())
}

/// On a disk that answers two requests a second: one save of a scope waits
/// for its commit, and `volumes` does not wait for the attach before it.
fn slow_disk(vm: &mut Vm, vmm: Vmm) -> Result {
    let (cell, watch) = run(vm, "change", Some(("late", true)))?;
    says(vm, watch, "changed")?;
    done(vm, &Request::Suspend(cell))?;
    let save = |host| Request::Scoped {
        root: cell,
        save: true,
        request: Box::new(Request::Save {
            cell,
            host,
            track: false,
            since: None,
        }),
    };
    let transfer = Transfer::new(vmm)?;
    let first = vm.submit(&save(transfer.host))?;
    let second = vm.submit(&save(transfer.host))?;
    let got = transfer.receive(1 << 30);
    match &replies(vm, &[first, second])?[..] {
        [
            (
                id,
                Message::Failed {
                    error: Error::Full, ..
                },
                _,
            ),
            (_, Message::Done { .. }, _),
        ] if *id == second => {}
        other => return Err(format!("two saves of one scope: {other:?}")),
    }
    got.join().map_err(|_| "the transfer panicked")??;

    let (other, _) = run(vm, "missing", None)?;
    let granted = vm.submit(&grant(other, "data", "d", rights::READ))?;
    let listed = vm.submit(&Request::Volumes)?;
    match &replies(vm, &[granted, listed])?[..] {
        [(id, Message::Done { .. }, _), (_, Message::Done { .. }, _)] if *id == listed => Ok(()),
        other => Err(format!("`volumes` behind an attach: {other:?}")),
    }
}

/// On a disk that never answers: whatever waits for it is refused once the
/// disk is given up, 30 s after it was asked, and the rest is answered.
fn silent_disk(vm: &mut Vm) -> Result {
    let (cell, _) = run(vm, "missing", None)?;
    let ids = [
        vm.submit(&create("data", SHAPE))?,
        vm.submit(&grant(cell, "data", "d", rights::READ))?,
        vm.submit(&Request::Volumes)?,
    ];
    let stats = vm.submit(&Request::Stats)?;
    let all = replies(vm, &[&ids[..], &[stats]].concat())?;
    let limit = |id| Duration::from_secs(if id == stats { 10 } else { 40 });
    let right = |(id, reply, after): &(u32, Message, Duration)| {
        matches!(reply, Message::Done { .. }) == (*id == stats) && *after < limit(*id)
    };
    match all.iter().all(right) {
        true => Ok(()),
        false => Err(format!("a disk that never answers: {all:?}")),
    }
}

/// A VM's state directory and what is asked of it with `rhizo`; removed,
/// and its VM powered off, with this.
struct State<'a> {
    rhizo: &'a Path,
    dir: PathBuf,
}

impl State<'_> {
    /// Whether `rhizo words` succeeded, and what it said.
    fn ask(&self, words: &[&str]) -> Result<(bool, String)> {
        let mut command = Command::new(self.rhizo);
        command.arg("--state").arg(&self.dir).args(words);
        let out = command.stdin(Stdio::null()).output();
        let out = out.map_err(|e| format!("cannot run {}: {e}", self.rhizo.display()))?;
        let said = [out.stdout, out.stderr].concat();
        Ok((
            out.status.success(),
            String::from_utf8_lossy(&said).into_owned(),
        ))
    }

    /// Fails unless `rhizo words` ends as `ok` says, having said `what`.
    fn says(&self, words: &[&str], ok: bool, what: &str) -> Result<String> {
        match self.ask(words)? {
            (is, said) if is == ok && said.contains(what) => Ok(said),
            (_, said) => {
                let words = words.join(" ");
                Err(format!("`rhizo {words}`: expected `{what}`, said {said}"))
            }
        }
    }
}

impl Drop for State<'_> {
    fn drop(&mut self) {
        let _ = self.ask(&["down"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The same with `rhizo` (spec `control-plane`, "Volume commands" and
/// "Giving a cell a volume"): a store has one VM, and what a cell made
/// durable is there after the VM was killed.
pub(super) fn commands(vmm: Vmm, accel: Accel, kernel: &Path, rhizo: &Path) -> Result {
    let tools = crate::tools::dir()?;
    let named = |what: &str| tools.join(format!("volumes-{}-{what}", std::process::id()));
    let store = Store(named("store.img"));
    let saved = Store(named("cell.rhzc"));
    let (path, saved) = (store.0.to_string_lossy(), saved.0.to_string_lossy());
    let state = |what| State {
        rhizo,
        dir: named(what),
    };
    let (vm, other) = (state("a"), state("b"));
    let kernel = kernel.to_string_lossy();
    let arch = crate::arch::current().id();
    let up = ["up", "--vmm", vmm.id(), "--arch", arch, "--accel"];
    let up = [
        &up[..],
        &[accel.id(), "--kernel", &kernel, "--store", &path],
    ]
    .concat();
    vm.says(&[&up[..], &["--store-size", "64M"]].concat(), true, "is up")?;
    other.says(&up, false, "another VM uses it")?;
    other.says(&["ps"], false, "")?;

    let create = "volume create data --size 4M --files 64 --cache 1M";
    let create: Vec<&str> = create.split(' ').collect();
    vm.says(&create, true, "made volume data")?;
    let keep = ["run", "volume", "--volume", "data:/v:rw", "--", "keep"];
    vm.says(&keep, true, "kept")?;
    // It checks that it cannot write there.
    let find = ["run", "volume", "--volume", "data:/v", "--", "find"];
    vm.says(&find, true, "found")?;
    if !super::vmm_ends_with_its_server(&vm.dir)? {
        return Err("the VMM outlived its server".into());
    }
    vm.says(&up, true, "is up")?;
    vm.says(&find, true, "found")?;

    // The identifier in `cell N started` and `as suspended cell N`.
    let cell = |said: &str| -> Result<String> {
        let after = said.split("cell ").nth(1).unwrap_or_default();
        let id: String = after.chars().take_while(char::is_ascii_digit).collect();
        (!id.is_empty())
            .then_some(id)
            .ok_or(format!("no cell in {said}"))
    };
    let run = ["run", "volume", "--detach", "--volume", "data:/v:rw"];
    let id = cell(&vm.says(&[&run[..], &["--", "across"]].concat(), true, "started")?)?;
    vm.says(&["suspend", &id], true, "suspended")?;
    vm.says(&["save", &id, &saved], true, "")?;
    vm.says(&["kill", &id], true, "killed")?;
    let load = ["load", &saved, "--bind-volume", "data=data:rw"];
    let id = cell(&vm.says(&load, true, "suspended cell")?)?;
    vm.says(&["resume", &id], true, "resumed")?;
    vm.says(&["grants", &id], true, "[read,write] as data")?;
    vm.says(&["kill", &id], true, "killed")?;

    let run = ["run", "volume", "--detach", "--", "rounds"];
    let id = cell(&vm.says(&run, true, "started")?)?;
    let grant = ["grant", "volume", "data", "--to", &id, "--at", "/v"];
    let write = ["--rights", "read,write", "--label", "l"];
    let granted = vm.says(&[&grant[..], &write].concat(), true, "[read,write] as l")?;
    let grant = granted.split(' ').nth(1).unwrap_or_default();
    vm.says(&["volume", "ls"], true, "4.0 MiB")?;
    let remove = ["volume", "rm", "data"];
    vm.says(&remove, false, "a cell holds it")?;
    vm.says(&["revoke", grant], true, "revoked")?;
    vm.says(&remove, true, "removed volume data")?;
    vm.says(&["volume", "ls"], true, "0 volumes").map(drop)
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
    let grant = |name, label, rights| grant(cell, name, label, rights);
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
    // A scope sees what its own cells hold, and no volume's name.
    let (other, _) = run(vm, "missing", None)?;
    let scoped = |root, request| Request::Scoped {
        root,
        save: true,
        request: Box::new(request),
    };
    match done(vm, &scoped(cell, Request::Grants(cell)))?.0 {
        Body::Grants(all) if all == [row.clone()] => {}
        listed => return Err(format!("a scope's own {row:?}, listed {listed:?}")),
    }
    match done(vm, &scoped(other, Request::Grants(other)))?.0 {
        Body::Grants(all) if all.is_empty() => {}
        listed => return Err(format!("a scope with no volume lists {listed:?}")),
    }
    refused(vm, &scoped(other, Request::Grants(cell)), Error::Denied, "")?;
    refused(vm, &scoped(cell, Request::Volumes), Error::Denied, "")?;
    done(vm, &Request::Kill(other))?;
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

/// A cell saved with its volume, and loaded with it bound: its file, and its
/// bundle.
fn saved_and_loaded(vm: &mut Vm, vmm: Vmm) -> Result<(Vec<u8>, Vec<u8>)> {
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
    Ok((file, tree))
}
