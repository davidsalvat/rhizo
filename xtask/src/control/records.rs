//! Parts of the `control` step: who may ask, and what the audit log says of it.

use super::*;

/// Connections to a control kernel's vsock that do not present its secret
/// run no request (change `authenticate-control-channel`): each one asks
/// for the power off and is reset without a byte back, then the host's
/// connection is greeted and answered, and the kernel counted the
/// refusals. Nothing to check on a VM without a socket device.
pub(super) fn strangers_are_refused(
    vmm: Vmm,
    accel: Accel,
    kernel: &Path,
    reproduce: &str,
) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::boot(vmm, kernel, opts, Stdio::null())?;
    let fail = |vm: &Vm, what: &str, expected: &str, actual: &str| {
        Failure::new("control", what)
            .expected(expected)
            .actual(format!(
                "{actual}\nconsole:\n{}",
                String::from_utf8_lossy(&vm.console)
            ))
            .hint("the kernel admits a vsock connection only after its first 32 bytes are the secret it printed on the serial line (`Gate`)")
            .reproduce(reproduce)
            .into_error()
    };
    let (Some(v), Some(secret)) = (vm.vsock, vm.secret()) else {
        let why = match vm.vsock {
            None => vm.channel.clone(),
            Some(_) => String::from("serial line (the kernel gave no vsock secret)"),
        };
        report::text(&format!("[xtask] control: frames over the {why}"));
        if vsock_required(vmm, accel) {
            return Err(fail(
                &vm,
                "on a CI runner a VMM with a socket device carries the control frames over vsock",
                "vsock",
                &why,
            ));
        }
        return Ok(());
    };
    report::text("[xtask] control: frames over vsock, strangers checked");
    let power_off = Request::Shutdown.encode(1);
    let mut wrong = secret;
    wrong[SECRET_LEN - 1] ^= 1;
    let strangers = [
        ("no secret", power_off.repeat(3)),
        ("a wrong secret", [&wrong[..], &power_off].concat()),
        (
            "half the secret, then nothing",
            secret[..SECRET_LEN / 2].to_vec(),
        ),
    ];
    for (what, first) in &strangers {
        let (reader, writer) =
            connect(v, first).map_err(|e| format!("cannot connect to the vsock: {e}"))?;
        let (tx, got) = mpsc::sync_channel(EVENTS);
        thread::spawn(move || read_frames(reader, &tx, None));
        // A reset ends the reader, which got nothing: no hello, no reply.
        match got.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Disconnected(_)) => {}
            other => {
                return Err(fail(
                    &vm,
                    &format!("a vsock connection with {what} is reset and gets nothing"),
                    "the connection reset, nothing received",
                    &format!("{other:?}"),
                ));
            }
        }
        drop(writer);
    }
    vm.attach(vmm)?;
    match vm.call(&Request::List)? {
        (Message::Done { .. }, _) => {}
        (other, _) => {
            return Err(fail(
                &vm,
                "the host's connection is answered after the strangers",
                "a reply to `list`",
                &format!("{other:?}"),
            ));
        }
    }
    let counted = format!(
        "refused a connection without the secret ({} so far)",
        strangers.len()
    );
    // Each refusal is also audited (design D18 of `add-cell-hierarchy`):
    // folded per second, the counts of the records add up to the refusals.
    let audited = |vm: &Vm| -> u32 {
        vm.audit
            .iter()
            .filter(|r| r.kind == rhizo_control::audit::Kind::Auth)
            .map(|r| r.count)
            .sum()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while (!String::from_utf8_lossy(&vm.console).contains(&counted)
        || audited(&vm) < strangers.len() as u32)
        && Instant::now() < deadline
    {
        match vm.next(Duration::from_millis(100)) {
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            _ => {}
        }
    }
    if audited(&vm) != strangers.len() as u32 {
        return Err(fail(
            &vm,
            "the kernel audits each refused connection",
            &format!("`auth-refused` records counting {}", strangers.len()),
            &format!("{:?}", vm.audit),
        ));
    }
    if !String::from_utf8_lossy(&vm.console).contains(&counted) {
        return Err(fail(
            &vm,
            "the kernel counts and reports each refusal",
            &counted,
            "",
        ));
    }
    let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    if String::from_utf8_lossy(&vm.console).contains(&hex) {
        return Err(fail(
            &vm,
            "the secret never reaches the console text",
            "no secret line",
            "",
        ));
    }
    vm.shutdown();
    Ok(())
}

/// The CRC-32C a snapshot or a bundle ends in, as the audit log writes it.
pub(super) fn crc_of(bytes: &[u8]) -> String {
    let crc = bytes.last_chunk().copied().unwrap_or_default();
    format!("{:08x}", u32::from_le_bytes(crc))
}

/// The bytes the kernel sends for `request`, made for the host's end of a
/// transfer, and that end; or why it refused, no connection made.
pub(super) fn saved_by(
    vm: &mut Vm,
    vmm: Vmm,
    request: impl FnOnce(rhizo_control::Host) -> Request,
) -> Result<Result<(Vec<u8>, rhizo_control::Host, Body)>> {
    let transfer = Transfer::new(vmm)?;
    let host = transfer.host;
    let id = vm.submit(&request(host))?;
    let mut bytes = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if bytes.is_none()
            && let Some(stream) = transfer.admit()?
        {
            let most = u64::from(vmm::DEFAULT_MEMORY_MIB) << 20;
            bytes = Some(receive(&stream, most, STALL_WAIT)?);
        }
        match vm.next(Duration::from_millis(5)) {
            Some(Event::Frame(f)) if f.id == id => {
                return match (Message::decode(&f), bytes) {
                    (Ok(Message::Done { body, .. }), Some(bytes)) => Ok(Ok((bytes, host, body))),
                    (Ok(Message::Failed { message, .. }), None) => {
                        Ok(Err(String::from_utf8_lossy(&message).into_owned()))
                    }
                    (reply, bytes) => {
                        let n = bytes.map_or(0, |b| b.len());
                        Err(format!("{n} bytes came, and the reply {reply:?}"))
                    }
                };
            }
            Some(Event::Frame(f)) => vm.keep_audit(&f),
            Some(Event::Text(t)) => vm.console.extend(t),
            Some(Event::Exited) => return Err("the VM ended".into()),
            _ if Instant::now() > deadline => return Err("no reply in 60 s".into()),
            _ => {}
        }
    }
}

/// The details of the records of `kind` that came since the last call.
pub(super) fn records_of(vm: &mut Vm, kind: rhizo_control::audit::Kind) -> Result<Vec<String>> {
    // A record made as a request fails leaves after its reply.
    done(vm, &Request::Stats)?;
    let records = std::mem::take(&mut vm.audit).into_iter();
    Ok(records
        .filter(|r| r.kind == kind)
        .map(|r| String::from_utf8_lossy(&r.detail).into_owned())
        .collect())
}

/// Spec `control-plane`, "The kernel's record of a save" and "The save
/// right of a scope" (change `record-saves-in-the-kernel`): a save of each
/// kind leaves one record with the size and CRC-32C of the bytes received;
/// one cut halfway, or refused by its listener, a second one with what may
/// have left; and a scope without the save right gets no byte of any,
/// while it still drives its cells.
pub(super) fn saves_are_recorded(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    use rhizo_control::audit::Kind;
    type Save = fn(u32, rhizo_control::Host, u64) -> Request;
    let whole = |cell, host, track, since| Request::Save {
        cell,
        host,
        track,
        since,
    };
    // Each with its name in the record; the diff's base is the one before.
    let kinds: [(&str, Save); 6] = [
        ("save", |cell, host, _| Request::Save {
            cell,
            host,
            track: false,
            since: None,
        }),
        ("save --with-views", |cell, host, _| Request::SaveViews {
            cell,
            host,
        }),
        ("save --tree", |cell, host, _| Request::SaveTree {
            cell,
            host,
        }),
        ("save --track", |cell, host, _| Request::Save {
            cell,
            host,
            track: true,
            since: None,
        }),
        ("save --since", |cell, host, id| Request::Save {
            cell,
            host,
            track: false,
            since: Some(id),
        }),
        ("save --track --since", |cell, host, id| Request::Save {
            cell,
            host,
            track: true,
            since: Some(id),
        }),
    ];
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let vm = &mut Vm::start(vmm, kernel, opts, Stdio::null())?;
    let run = |vm: &mut Vm, parent: u32| -> Result<u32> {
        let request = Request::Run(Run {
            image: b"ballast".to_vec(),
            argv: [&b"ballast"[..], b"await"].map(<[u8]>::to_vec).to_vec(),
            placement: Placement {
                parent,
                limits: rhizo_control::Limits {
                    memory: if parent == 0 { 64 << 20 } else { 16 << 20 },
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
        // Until it filled its memory.
        let watch = vm.submit(&Request::Output(cell))?;
        let mut said = Vec::new();
        while !String::from_utf8_lossy(&said).contains("filled") {
            match vm.next(Duration::from_secs(60)) {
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
        let cells = Vec::from([cell]);
        done(vm, &Request::Unwatch { id: watch, cells })?;
        Ok(cell)
    };
    let top = run(vm, 0)?;
    let cell = run(vm, top)?;
    done(vm, &Request::Suspend(cell))?;
    records_of(vm, Kind::Saved)?;

    let scoped = |save, request| Request::Scoped {
        root: top,
        save,
        request: Box::new(request),
    };
    for scope in [false, true] {
        let mut base = 0;
        for (name, request) in kinds {
            let made = |host| match (request(cell, host, base), scope) {
                (request, true) => scoped(true, request),
                (request, false) => request,
            };
            let (bytes, to, body) = saved_by(vm, vmm, made)??;
            if let Body::Saved { export_id, .. } = body {
                base = export_id;
            }
            let [a, b, c, d] = to.ip;
            let expected = format!(
                "{name} of cell {cell}, {} bytes, crc {}, to {a}.{b}.{c}.{d}:{}{}",
                bytes.len(),
                crc_of(&bytes),
                to.port,
                match scope {
                    true => format!(", scoped to cell {top}"),
                    false => String::new(),
                }
            );
            let found = records_of(vm, Kind::Saved)?;
            if found != [expected.clone()] {
                return Err(format!("expected {expected:?}, found {found:?}"));
            }
        }
    }

    // A listener that takes some bytes and closes, and one that is gone.
    let transfer = Transfer::new(vmm)?;
    let id = vm.submit(&whole(cell, transfer.host, false, None))?;
    let mut stream = transfer.accept()?;
    stream
        .read_exact(&mut [0; 64 << 10])
        .map_err(|e| format!("the first bytes of a save: {e}"))?;
    drop(stream);
    let gone = Transfer::new(vmm)?.host;
    let second = vm.submit(&whole(cell, gone, false, None))?;
    for id in [id, second] {
        let reply = loop {
            match vm.next(Duration::from_secs(60)) {
                Some(Event::Frame(f)) if f.id == id => break Message::decode(&f),
                Some(Event::Frame(f)) => vm.keep_audit(&f),
                Some(Event::Text(t)) => vm.console.extend(t),
                other => return Err(format!("no reply to a save cut: {other:?}")),
            }
        };
        if !matches!(reply, Ok(Message::Failed { .. })) {
            return Err(format!("a save cut is a failed one, not {reply:?}"));
        }
    }
    let found = records_of(vm, Kind::Saved)?;
    let left = |record: &str| -> Option<(u64, u64)> {
        let rest = record.strip_prefix(&format!("save of cell {cell} cut: at most "))?;
        let (left, rest) = rest.split_once(" of ")?;
        Some((left.parse().ok()?, rest.split_once(' ')?.0.parse().ok()?))
    };
    match &found[..] {
        [first, cut, second, none]
            if first.starts_with("save of ")
                && second.starts_with("save of ")
                && left(cut).is_some_and(|(n, of)| (64 << 10..of).contains(&n))
                && left(none).is_some_and(|(n, _)| n == 0) => {}
        _ => return Err(format!("a save cut halfway, then one refused: {found:?}")),
    }

    // Without the save right: a suspended cell, then a template. Like
    // refusals of a second share a record, whose count says how many.
    let refused = |vm: &mut Vm, (_, request): (&str, Save)| -> Result {
        match saved_by(vm, vmm, |host| scoped(false, request(cell, host, 1)))? {
            Err(why) if why.contains("may not save") => Ok(()),
            got => {
                let got = got.map(|(bytes, ..)| bytes.len());
                Err(format!("a save by a scope without the save right: {got:?}"))
            }
        }
    };
    let audited = |vm: &mut Vm, expected: [(&str, u32); 3]| -> Result {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            done(vm, &Request::Stats)?;
            let found = expected.map(|(name, _)| {
                let start = format!("{name} cell {cell}, scoped to cell {top}: ");
                let of = |r: &&rhizo_control::audit::Record| {
                    r.kind == Kind::Scope && r.detail.starts_with(start.as_bytes())
                };
                (name, vm.audit.iter().filter(of).map(|r| r.count).sum())
            });
            if found == expected {
                vm.audit.clear();
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("expected refusals {expected:?}, found {found:?}"));
            }
            thread::sleep(Duration::from_millis(100));
        }
    };
    vm.audit.clear();
    for kind in kinds {
        refused(vm, kind)?;
    }
    audited(
        vm,
        [("save", 4), ("save --with-views", 1), ("save --tree", 1)],
    )?;
    // Nor does a scope open or feed a published connection, its own cells'
    // neither (design D3 of `publish-ports`).
    for request in [
        Request::Connect { cell, port: 80 },
        Request::Bytes {
            connection: 1,
            piece: rhizo_control::Piece {
                taken: 0,
                end: rhizo_control::End::Open,
                data: b"x".to_vec(),
            },
        },
    ] {
        match vm.call(&scoped(true, request))? {
            (
                Message::Failed {
                    error: rhizo_control::Error::Denied,
                    ..
                },
                _,
            ) => {}
            (got, _) => return Err(format!("a scoped published connection: {got:?}")),
        }
    }
    vm.audit.clear();
    done(vm, &scoped(false, Request::Resume(cell)))?;
    done(vm, &scoped(false, Request::Output(cell)))?;
    done(vm, &scoped(false, Request::Freeze(cell)))?;
    refused(vm, kinds[0])?;
    audited(
        vm,
        [("save", 1), ("save --with-views", 0), ("save --tree", 0)],
    )?;
    // With it, the template too.
    let (bytes, ..) = saved_by(vm, vmm, |host| scoped(true, kinds[0].1(cell, host, 0)))??;
    let found = records_of(vm, Kind::Saved)?;
    if !matches!(&found[..], [r] if r.contains(&format!("crc {}, ", crc_of(&bytes)))) {
        return Err(format!("the save of a template: {found:?}"));
    }
    volumes_are_the_hosts(vm, cell, scoped)
}

/// Spec `control-plane`, "Giving a cell a volume": a scoped client lists,
/// makes, grows, removes and gives none, and each refusal is audited.
pub(super) fn volumes_are_the_hosts(
    vm: &mut Vm,
    cell: u32,
    scoped: impl Fn(bool, Request) -> Request,
) -> Result {
    use rhizo_control::audit::Kind;
    vm.audit.clear();
    let requests = [
        Request::Volumes,
        Request::VolumeCreate {
            name: b"data".to_vec(),
            shape: rhizo_control::VolumeShape::default(),
            most: None,
        },
        Request::VolumeGrow {
            name: b"data".to_vec(),
            blocks: 0,
            files: 0,
        },
        Request::VolumeRemove(b"data".to_vec()),
        Request::Grant {
            to: cell,
            object: rhizo_control::Grantable::Volume {
                name: b"data".to_vec(),
                at: b"/data".to_vec(),
            },
            rights: rhizo_control::rights::READ,
            label: b"data".to_vec(),
        },
    ];
    let asked = requests.len() as u32;
    for request in requests {
        match vm.call(&scoped(true, request))? {
            (
                Message::Failed {
                    error: rhizo_control::Error::Denied,
                    ..
                },
                _,
            ) => {}
            (got, _) => return Err(format!("volumes for a scope: {got:?}")),
        }
    }
    // Some may share a record, which comes once its second is over.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        done(vm, &Request::Stats)?;
        let of = |r: &&rhizo_control::audit::Record| r.kind == Kind::Scope;
        let found: u32 = vm.audit.iter().filter(of).map(|r| r.count).sum();
        if found == asked {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{asked} refusals about volumes, {found} audited"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// The host's end of a vsock connection, read here and only when asked: a
/// host that may stop reading.
pub(super) struct Slow {
    pub(super) reader: Box<dyn Read + Send>,
    pub(super) decoder: Decoder,
}

impl Slow {
    /// Connects `vm`'s requests and their replies to `on`.
    pub(super) fn connect(vm: &Vm, on: vmm::Vsock, secret: &[u8]) -> Result<Self> {
        let (reader, writer) = connect(on, secret).map_err(|e| format!("the vsock: {e}"))?;
        *vm.stdin.0.lock().unwrap_or_else(|e| e.into_inner()) = writer;
        Ok(Self {
            reader,
            decoder: Decoder::new(),
        })
    }

    /// The next message, and the request it answers.
    pub(super) fn next(&mut self) -> Result<(u32, Message)> {
        let mut byte = [0];
        loop {
            self.reader
                .read_exact(&mut byte)
                .map_err(|e| format!("the vsock connection is gone: {e}"))?;
            if let Some(Item::Frame(f)) = self.decoder.push(byte[0]) {
                let message = Message::decode(&f).map_err(|e| e.as_str().to_string())?;
                return Ok((f.id, message));
            }
        }
    }

    /// The reply to request `id`, past what comes before it.
    pub(super) fn reply(&mut self, id: u32) -> Result<Message> {
        loop {
            match self.next()? {
                (_, Message::Output { .. } | Message::Ended { .. }) => {}
                (of, message) if of == id => return Ok(message),
                _ => {}
            }
        }
    }

    /// Fills the way from the kernel to the host, which reads no more after
    /// this: the output of cells ([`loud`](Self::loud)) is asked for, and
    /// read until the head of the last cell's frame. The kernel queues a
    /// cell's output, 1 MiB in one frame, after the requests that came with
    /// the one for it: a save sent before that head came could be served
    /// with nothing queued yet.
    pub(super) fn fill(&mut self, vm: &mut Vm) -> Result {
        let mut head = Vec::new();
        for cell in self.loud(vm)? {
            let data = Vec::new();
            head = Message::Output { cell, data }.encode(vm.submit(&Request::Output(cell))?);
        }
        // Magic, version, kind and identifier, then the length.
        let mut read = [0; 12];
        loop {
            for byte in &mut read {
                self.reader
                    .read_exact(std::slice::from_mut(byte))
                    .map_err(|e| format!("the vsock connection is gone: {e}"))?;
                self.decoder.push(*byte);
            }
            if read[..8] == head[..8] {
                return Ok(());
            }
            if self.decoder.in_frame() {
                self.next()?;
            }
        }
    }

    /// Starts three cells that print 1 MiB each, all the kernel keeps of
    /// one, and returns them once they ended: past what the sockets
    /// between the kernel and the host hold, and under the 4 MiB that end
    /// the connection.
    pub(super) fn loud(&mut self, vm: &mut Vm) -> Result<[u32; 3]> {
        let mut loud = [0; 3];
        for cell in &mut loud {
            *cell = self.started(vm, "spill", &["spill", "16"])?;
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let id = vm.submit(&Request::List)?;
            let Message::Done {
                body: Body::List(rows),
                ..
            } = self.reply(id)?
            else {
                return Err("`list` has no rows".into());
            };
            let ended =
                |c: &&rhizo_control::CellInfo| loud.contains(&c.id) && c.state == State::Exited(0);
            if rows.iter().filter(ended).count() == loud.len() {
                return Ok(loud);
            }
            if Instant::now() > deadline {
                return Err(format!("`spill` did not end: {rows:?}"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub(super) fn started(&mut self, vm: &mut Vm, image: &str, args: &[&str]) -> Result<u32> {
        let id = vm.submit(&Request::Run(Run {
            image: image.into(),
            argv: args.iter().map(|a| a.as_bytes().to_vec()).collect(),
            files: vec![(b"/spill".to_vec(), vec![b'x'; 64 << 10])],
            ..Run::default()
        }))?;
        match self.reply(id)? {
            Message::Done {
                body: Body::Cell(cell),
                ..
            } => Ok(cell),
            other => Err(format!("`run {image}`: {other:?}")),
        }
    }
}

/// Spec `control-plane`, "No save goes unrecorded": the host stops
/// reading its vsock connection and what cells print fills the kernel's
/// queue, so a save's record could not leave: the save is refused within
/// the time the kernel waits, the next one sooner, their listener gets no
/// connection, and the same save goes once the host reads. A host that goes
/// away in the middle of the wait gets no save either, and the kernel
/// answers the next one. A serial line holds nothing back: nothing to
/// check there, which is said, and a failure where vsock has to be.
pub(super) fn no_save_goes_unrecorded(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::boot(vmm, kernel, opts, Stdio::null())?;
    let (Some(on), Some(secret)) = (vm.vsock, vm.secret()) else {
        if vsock_required(vmm, accel) {
            return Err(format!(
                "no vsock on a CI runner that has it: {}",
                vm.channel
            ));
        }
        report::text(
            "[xtask] control: SKIPPED a save while the host reads nothing: it needs a vsock",
        );
        vm.shutdown();
        return Ok(());
    };
    let mut host = Slow::connect(&vm, on, &secret)?;
    let cell = host.started(&mut vm, "idle", &["idle"])?;
    let id = vm.submit(&Request::Suspend(cell))?;
    match host.reply(id)? {
        Message::Done { .. } => {}
        other => return Err(format!("`suspend`: {other:?}")),
    }
    let save = |host| Request::Save {
        cell,
        host,
        track: false,
        since: None,
    };
    let transfer = Transfer::new(vmm)?;
    host.fill(&mut vm)?;
    let ids = [
        vm.submit(&save(transfer.host))?,
        vm.submit(&save(transfer.host))?,
    ];
    // Nobody reads for longer than the kernel waits.
    thread::sleep(Duration::from_secs(4));
    let mut waited = [Duration::ZERO; 2];
    for (id, waited) in ids.into_iter().zip(&mut waited) {
        match host.reply(id)? {
            Message::Failed { message, ns, .. }
                if message.starts_with(b"the audit log is full") =>
            {
                *waited = Duration::from_nanos(ns);
            }
            other => return Err(format!("a save while nobody reads its record: {other:?}")),
        }
    }
    if waited[0] > Duration::from_secs(2) || waited[1] > Duration::from_millis(500) {
        return Err(format!(
            "the kernel stood still for {waited:?}, not 1 s and 10 ms"
        ));
    }
    if transfer.admit()?.is_some() {
        return Err("a save refused for its record connected".into());
    }
    let to = transfer.host;
    let received = transfer.receive(u64::from(vmm::DEFAULT_MEMORY_MIB) << 20);
    let id = vm.submit(&save(to))?;
    match host.reply(id)? {
        Message::Done {
            body: Body::Bytes(n),
            ..
        } => {
            let bytes = received.join().map_err(|_| "the transfer panicked")??;
            if bytes.len() as u64 != n {
                return Err(format!("{} of {n} bytes of the save came", bytes.len()));
            }
        }
        other => return Err(format!("the same save once the host reads: {other:?}")),
    }

    // The host goes away while the kernel waits for it.
    let transfer = Transfer::new(vmm)?;
    host.fill(&mut vm)?;
    vm.submit(&save(transfer.host))?;
    thread::sleep(Duration::from_millis(300));
    // Both halves of the connection: `vm` holds the one it writes to.
    *vm.stdin.0.lock().unwrap_or_else(|e| e.into_inner()) = Box::new(std::io::sink());
    drop(host);
    let t0 = Instant::now();
    let mut host = Slow::connect(&vm, on, &secret)?;
    let id = vm.submit(&Request::List)?;
    match host.reply(id)? {
        Message::Done { .. } => {}
        other => return Err(format!("`list` after the host came back: {other:?}")),
    }
    let back = t0.elapsed();
    if transfer.admit()?.is_some() {
        return Err("a save whose host went away connected".into());
    }
    report::text(&format!(
        "[xtask] control: saves refused while the host reads nothing, after {waited:?}; a host \
         that went away was answered {back:?} after it came back"
    ));
    vm.shutdown();
    Ok(())
}

/// Cells that print, and an audit log that cannot be written, do not take the
/// VM in `state` away from its operator ([`answers_past_output`],
/// [`answers_past_a_stuck_log`]). Over a serial line, not `over_vsock`, four
/// cells that print do (issue #693): that case is skipped there, which is
/// said. On a CI runner with KVM the step fails without a vsock
/// ([`vsock_required`]).
pub(super) fn operator_keeps_the_way(
    state: &Path,
    over_vsock: bool,
    must: &dyn Fn(bool, &str, &str) -> Result,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    for (cells, serving) in [
        (1, Serving::Freely),
        (4, Serving::Freely),
        (1, Serving::Slowly),
        (1, Serving::Stopped),
    ] {
        if cells > 1 && !over_vsock {
            report::text(
                "[xtask] control: SKIPPED 4 cells that print over a serial line: they hold up \
                 the operator (issue #693)",
            );
            continue;
        }
        let answered = answers_past_output(state, cells, serving);
        let (Ok(said) | Err(said)) = &answered;
        report::text(&format!("[xtask] control: {said}"));
        must(
            answered.is_ok(),
            &format!("cells that print leave room for others and the operator: {said}"),
            "the end of every cell, and a reply to `list`",
        )?;
    }
    let ended = || {
        let console = std::fs::read_to_string(state.join("console.log")).unwrap_or_default();
        console.contains("[rhizo] the connection to the kernel ended")
    };
    must(
        !ended(),
        "cells that print do not end the connection to the kernel",
        "the same connection all along",
    )?;
    let answered = answers_past_a_stuck_log(state, over_vsock);
    report::text(&format!(
        "[xtask] control: the audit log stuck: {answered:?}, connection ended: {}",
        ended()
    ));
    must(
        answered.as_ref().is_ok_and(|a| (a.0 > 0) == over_vsock) && ended() == over_vsock,
        &format!("requests are answered after the server read nothing: {answered:?}"),
        "one answer to each request, over vsock some an error as the connection ended, and a \
         reply to one made after",
    )?;
    ok(&["ps"])?;
    must(
        !over_vsock || ok(&["audit", "tail"])?.contains("host reconnected"),
        "the audit log says that the server connected again",
        "a `reconnected` record in `rhizo audit tail`",
    )
}
