//! Images that stay loaded (protocol 19, design D7 of `add-images`), asked
//! for in frames: what `rhizo run --image` asks, and what a hostile client
//! would.

use super::*;
use rhizo_control::{Budgets, Error, Limits, NetBudget, OnDeadline, OnParentEnd, State};

const WAIT: Duration = Duration::from_secs(60);
/// The digest the image is loaded under. The kernel takes the host's word.
const DIGEST: [u8; 32] = [0x5a; 32];
/// What the first run alone is given, and what it writes over a file of the
/// image: its argument backwards.
const SECRETS: [&str; 4] = [
    "secret-of-an-argument",
    "secret-of-the-environment",
    "secret-of-a-file",
    "tnemugra-na-fo-terces",
];

fn refused(vm: &mut Vm, request: &Request, error: Error, why: &str) -> Result {
    match vm.call(request)?.0 {
        Message::Failed {
            error: e, message, ..
        } if e == error && String::from_utf8_lossy(&message).contains(why) => Ok(()),
        other => Err(format!("not {error:?} with `{why}`, but {other:?}")),
    }
}

/// `motd` of the image `digest` with the arguments `more`, found through
/// `PATH`.
fn motd(digest: [u8; 32], more: &[&str]) -> Run {
    let argv = [&["motd"], more].concat();
    Run {
        image: b"motd.tar".to_vec(),
        digest: Some(digest),
        argv: argv.into_iter().map(Vec::from).collect(),
        envp: vec![b"PATH=/none:/usr/bin".to_vec()],
        watch: true,
        placement: Placement::root(),
        ..Run::default()
    }
}

/// The cells that the runs `ids` started, once each said `ready`, and what
/// each said.
fn ready(vm: &mut Vm, ids: &[u32]) -> Result<Vec<(u32, String)>> {
    let mut all = vec![(None, String::new()); ids.len()];
    while !all.iter().all(|(_, said)| said.contains("ready")) {
        let f = match vm.next(WAIT) {
            Some(Event::Frame(f)) => f,
            Some(Event::Text(t)) => {
                vm.console.extend(t);
                continue;
            }
            other => return Err(format!("{all:?}, then {other:?}")),
        };
        let Some(i) = ids.iter().position(|&id| id == f.id) else {
            vm.keep_audit(&f);
            continue;
        };
        match Message::decode(&f) {
            Ok(Message::Done {
                body: Body::Cell(c),
                ..
            }) => all[i].0 = Some(c),
            Ok(Message::Output { data, .. }) => all[i].1 += &String::from_utf8_lossy(&data),
            other => return Err(format!("{all:?}, then {other:?}")),
        }
    }
    let one = |(cell, said): (Option<u32>, _)| Ok((cell.ok_or("output before the reply")?, said));
    all.into_iter().map(one).collect()
}

/// Which of [`SECRETS`] the memory and files of `cell` hold.
fn secrets_in(vm: &mut Vm, vmm: Vmm, cell: u32) -> Result<Vec<&'static str>> {
    done(vm, &Request::Suspend(cell))?;
    let (bytes, _) = save(vm, vmm, cell)?;
    let holds = |s: &&str| bytes.windows(s.len()).any(|w| w == s.as_bytes());
    Ok(SECRETS.into_iter().filter(holds).collect())
}

/// Two loads of `image` under [`DIGEST`] asked for at once: one makes the
/// template, which this gives.
fn load_twice(vm: &mut Vm, vmm: Vmm, image: &[u8]) -> Result<u32> {
    let mut loads = Vec::new();
    for _ in 0..2 {
        let transfer = Transfer::new(vmm)?;
        let load = Request::LoadImage {
            size: image.len() as u64,
            host: transfer.host,
            digest: DIGEST,
        };
        loads.push(vm.submit(&load)?);
        // The one refused before its bytes are fetched is sent none.
        drop(transfer.send(image.to_vec()));
    }
    let (mut made, mut refused) = (Vec::new(), 0);
    while made.len() + refused < 2 {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if loads.contains(&f.id) => match Message::decode(&f) {
                Ok(Message::Done {
                    body: Body::Cell(c),
                    ..
                }) => made.push(c),
                Ok(Message::Failed { message, .. })
                    if String::from_utf8_lossy(&message).contains("loaded already") =>
                {
                    refused += 1
                }
                other => return Err(format!("two loads of one image: {other:?}")),
            },
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("two loads of one image: {other:?}")),
        }
    }
    match made[..] {
        [one] => Ok(one),
        _ => Err(format!("two loads of one image made {made:?}")),
    }
}

/// Spec `images`, "An image stays loaded" and "Runs of one image are apart",
/// on a kernel of its own.
pub(super) fn check(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let vm = &mut vm;
    let path = crate::cells_dir().join("motd");
    let program = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let run = Request::Run(Run {
        image: b"idle".to_vec(),
        files: vec![
            (b"/usr/bin/motd".to_vec(), program),
            (b"/etc/motd".to_vec(), b"as made".to_vec()),
        ],
        placement: Placement::root(),
        ..Run::default()
    });
    let (Body::Cell(made), _) = done(vm, &run)? else {
        return Err("`run` returned no cell".into());
    };
    done(vm, &Request::Suspend(made))?;
    let (image, _) = save(vm, vmm, made)?;

    // To a scope, the same words whether the image is there or not.
    let scoped = |request| Request::Scoped {
        root: made,
        save: true,
        request: Box::new(request),
    };
    let under = |digest| {
        let mut run = motd(digest, &[]);
        run.placement.parent = made;
        scoped(Request::Run(run))
    };
    let theirs = "the host's to start";
    refused(vm, &under(DIGEST), Error::Denied, theirs)?;
    let first = motd(DIGEST, &[SECRETS[0]]);
    refused(
        vm,
        &Request::Run(first.clone()),
        Error::NoImage,
        "no image is loaded",
    )?;
    let template = load_twice(vm, vmm, &image)?;
    refused(vm, &under(DIGEST), Error::Denied, theirs)?;
    refused(vm, &under([1; 32]), Error::Denied, theirs)?;
    let nowhere = Transfer::new(vmm)?;
    let load = Request::LoadImage {
        size: image.len() as u64,
        host: nowhere.host,
        digest: [1; 32],
    };
    refused(vm, &scoped(load), Error::Denied, "")?;
    if nowhere.admit()?.is_some() {
        return Err("a scope's load of an image was fetched".into());
    }

    let mut first = first;
    first.envp.push(format!("SECRET={}", SECRETS[1]).into());
    first.files = vec![(b"/etc/given".to_vec(), SECRETS[2].into())];
    let id = vm.submit(&Request::Run(first))?;
    let first = ready(vm, &[id])?[0].0;
    // More than are on their way at once within a request's time.
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(vm.submit(&Request::Run(motd(DIGEST, &[])))?);
    }
    let mut cells = Vec::new();
    for (cell, said) in ready(vm, &ids)? {
        if said != "as made ready\n" {
            return Err(format!(
                "after another run of its image, a cell says {said:?}"
            ));
        }
        cells.push(cell);
    }
    let found = secrets_in(vm, vmm, first)?;
    if found != SECRETS {
        return Err(format!(
            "the first run holds {found:?} alone: nothing is shown"
        ));
    }
    let found = secrets_in(vm, vmm, cells[0])?;
    if !found.is_empty() {
        return Err(format!(
            "the next run of an image holds {found:?} of the first"
        ));
    }
    let gone = Run {
        argv: vec![b"gone".to_vec()],
        ..motd(DIGEST, &[])
    };
    refused(vm, &Request::Run(gone), Error::Failed, "gone")?;

    // Once the operator ends it, its cells go on and it can be loaded again.
    done(vm, &Request::Kill(template))?;
    refused(
        vm,
        &Request::Run(motd(DIGEST, &[])),
        Error::NoImage,
        "no image is loaded",
    )?;
    load_twice(vm, vmm, &image)?;
    let Body::List(rows) = done(vm, &Request::List)?.0 else {
        return Err("`ps` returned no cells".into());
    };
    let live = |id: &u32| {
        rows.iter()
            .any(|r| r.id == *id && r.state == State::Running)
    };
    if !cells[1..].iter().all(live) {
        return Err(format!("the cells of an image that was ended: {rows:?}"));
    }
    budgets_come_with_the_run(vm)?;
    let records = records_of(vm, rhizo_control::audit::Kind::Created)?;
    let of = format!("run motd.tar of image sha256:{}", "5a".repeat(32));
    let count = |what: &str| records.iter().filter(|r| r.contains(what)).count();
    match (count(&of), count("load image sha256:5a5a")) {
        (8, 2) if SECRETS.iter().all(|s| count(s) == 0) => Ok(()),
        _ => Err(format!("audited {records:?}")),
    }
}

/// Spec `control-plane`, "Budgets from the start": a run carries them, so
/// what its program starts has them, however soon the program ends; one
/// that cannot be had starts nothing.
fn budgets_come_with_the_run(vm: &mut Vm) -> Result {
    let run = |net, ns| {
        let budgets = Budgets {
            net,
            deadline: Some(Some((ns, OnDeadline::Kill))),
        };
        Run {
            budgets,
            ..motd(DIGEST, &[])
        }
    };
    let mib = |n: u64| {
        let (bps, conns) = (n << 20, 8);
        Some(Some(NetBudget { bps, conns }))
    };
    let placed = |parent, memory, cells| Placement {
        parent,
        limits: Limits {
            memory,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        },
        ..Placement::root()
    };
    let mut below = run(mib(1), 3_600_000_000_000);
    below.placement = placed(0, 32 << 20, 2);
    let parent = vm.submit(&Request::Run(below))?;
    let parent = ready(vm, &[parent])?[0].0;
    let mut above = run(mib(2), 3_600_000_000_000);
    above.placement = placed(parent, 8 << 20, 0);
    let cells = |vm: &mut Vm| match done(vm, &Request::List)?.0 {
        Body::List(rows) => Ok(rows.len()),
        other => Err(format!("`ps` gave {other:?}")),
    };
    let before = cells(vm)?;
    refused(vm, &Request::Run(above), Error::Invalid, "network budget")?;
    if cells(vm)? != before {
        return Err("a run whose budget was refused left a cell".into());
    }
    // Its deadline reaches the child it leaves behind.
    let mut short = run(None, 2_000_000_000);
    short.placement = placed(0, 32 << 20, 2);
    let short = vm.submit(&Request::Run(short))?;
    let short = ready(vm, &[short])?[0].0;
    let mut child = motd(DIGEST, &[]);
    child.placement = placed(short, 8 << 20, 0);
    child.placement.on_parent_end = OnParentEnd::Promote;
    let id = vm.submit(&Request::Run(child))?;
    ready(vm, &[id])?;
    done(vm, &Request::Kill(short))?;
    loop {
        match vm.next(WAIT) {
            Some(Event::Frame(f)) if f.id == id => match Message::decode(&f) {
                Ok(Message::Ended {
                    state: State::Killed,
                    ..
                }) => break,
                other => return Err(format!("a child left by a run with a deadline: {other:?}")),
            },
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            other => return Err(format!("a child left by a run with a deadline: {other:?}")),
        }
    }
    Ok(())
}
