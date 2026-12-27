//! Parts of the `control` step: servers that start, end and come back.

use super::*;

/// What the background server of the VM in `state` started beside its own
/// threads: TCP listeners of its own, children, and builds, which its log
/// tells of.
pub(super) fn server_starts(state: &Path) -> Result<String> {
    let read = |path: &Path| {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let info = read(&state.join("state"))?;
    let pid = info.lines().find_map(|l| l.strip_prefix("pid="));
    let proc = Path::new("/proc").join(pid.ok_or("the state names no server")?);
    let mut sockets = Vec::new();
    let fds = std::fs::read_dir(proc.join("fd")).map_err(|e| e.to_string())?;
    for fd in fds.flatten() {
        let to = std::fs::read_link(fd.path()).unwrap_or_default();
        let inode = to.to_str().and_then(|t| t.strip_prefix("socket:["));
        sockets.extend(inode.map(|i| i.trim_end_matches(']').to_string()));
    }
    // Fields 4 and 10: the state (0A: listening) and the inode.
    let listeners = read(Path::new("/proc/net/tcp"))?
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|f| {
            f.get(3) == Some(&"0A") && f.get(9).is_some_and(|i| sockets.contains(&i.to_string()))
        })
        .count();
    let children = children(&proc)?;
    let built = read(&state.join("server.log"))?.contains("Finished `");
    Ok(format!(
        "{}, {children} child{}, {}",
        match listeners {
            0 => "no listener".into(),
            n => format!("{n} listeners"),
        },
        if children == 1 { "" } else { "ren" },
        if built { "cargo ran" } else { "nothing built" }
    ))
}

/// The number of children of the process at `proc` (`/proc/PID`). Each is
/// listed under one of its threads, and passes to another when that one
/// ends: what was read counts only if every thread is still there after.
pub(super) fn children(proc: &Path) -> Result<usize> {
    let task = proc.join("task");
    let gone = |e| format!("cannot read {}: {e}", task.display());
    let mut why = String::new();
    for _ in 0..1000 {
        let threads: Vec<PathBuf> = std::fs::read_dir(&task)
            .map_err(gone)?
            .map(|t| Ok(t?.path()))
            .collect::<std::io::Result<_>>()
            .map_err(gone)?;
        let count = threads.iter().try_fold(0, |n, thread| {
            let children = std::fs::read_to_string(thread.join("children"))?;
            Ok::<_, std::io::Error>(n + children.split_whitespace().count())
        });
        match count {
            Ok(n) if threads.iter().all(|t| t.exists()) => return Ok(n),
            Ok(_) => why = "its threads keep ending".into(),
            Err(e) => why = e.to_string(),
        }
    }
    Err(format!(
        "cannot read the children of {}: {why}",
        proc.display()
    ))
}

/// Kills the background server of the VM in `state` with SIGKILL, and says
/// whether its VMM ended too, within ten seconds.
pub(super) fn vmm_ends_with_its_server(state: &Path) -> Result<bool> {
    let info = std::fs::read_to_string(state.join("state")).map_err(|e| e.to_string())?;
    let pid = |key: &str| -> Result<i32> {
        let value = info.lines().find_map(|l| l.strip_prefix(key));
        let pid = value.and_then(|v| v.parse().ok()).filter(|&p| p > 1);
        pid.ok_or_else(|| format!("the state has no `{key}`: {info}"))
    };
    let (server, vmm) = (pid("pid=")?, pid("vmm_pid=")?);
    // SAFETY: a signal to one process, the server this step started.
    unsafe { libc::kill(server, libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // Ended, whether or not anyone waited for it (`Z`), and with it every
        // thread: until the last one its files are open, the store's among
        // them, which is locked.
        let stat = std::fs::read_to_string(format!("/proc/{vmm}/stat"));
        let threads = std::fs::read_dir(format!("/proc/{vmm}/task")).map_or(0, Iterator::count);
        if threads > 1 || stat.is_ok_and(|s| !s.contains(") Z ")) {
            if Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            // SAFETY: a signal to one process, the VMM that server started.
            unsafe { libc::kill(vmm, libc::SIGKILL) };
            return Ok(false);
        }
        return Ok(true);
    }
}

/// The key of the broker's link (spec `control-plane`, "The broker's key"):
/// in a file of mode 0600, and in no other file of the state directory, no
/// command line and no environment of a process that can be read.
pub(super) fn broker_key(must: &dyn Fn(bool, &str, &str) -> Result, state: &Path) -> Result {
    use std::os::unix::fs::PermissionsExt;
    let path = state.join("broker.key");
    let key = std::fs::read(&path).unwrap_or_default();
    let mode = std::fs::metadata(&path).map_or(0, |m| m.permissions().mode() & 0o777);
    must(
        key.len() == 65 && mode == 0o600,
        "`rhizo up --accelerator` makes the broker's key, its user's alone",
        "a `broker.key` of 65 bytes and mode 0600",
    )?;
    let files = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect()
    };
    let processes = files(Path::new("/proc"))
        .into_iter()
        .flat_map(|p| [p.join("cmdline"), p.join("environ")]);
    let shown = files(state)
        .into_iter()
        .filter(|p| *p != path && p.is_file())
        .chain(processes)
        .find(|p| std::fs::read(p).is_ok_and(|b| b.windows(64).any(|w| *w == key[..64])));
    must(
        shown.is_none(),
        "the broker's key is in its file only",
        &format!("no copy of it, found one in {shown:?}"),
    )
}

/// Accelerators through `rhizo` (spec `control-plane`, "Listing devices",
/// and spec `accelerators`, "A granted model session"; task 1.5 of
/// `add-accelerators`), on the fake engine `rhizo up --accelerator fake`
/// registered: a cell started with a handle of 1 GiB shows in `rhizo accel
/// ls` under its domain, its grant is audited and listed, and revoked it
/// leaves; `rhizo grant accel` gives it one again, and refused one beyond
/// the device's budget, audits the refusal; a cell with a handle of 1 KiB and one session chats with the
/// fake model and is refused beyond both. Only Firecracker and Cloud
/// Hypervisor without a tap device have no broker to register.
pub(super) fn accelerators(
    ok: &dyn Fn(&[&str]) -> Result<String>,
    must: &dyn Fn(bool, &str, &str) -> Result,
    vmm: Vmm,
) -> Result {
    let out = ok(&["accel", "ls"])?;
    if !out.contains("`fake`") && matches!(vmm, Vmm::Firecracker | Vmm::CloudHypervisor) {
        eprintln!(
            "(no accelerator broker on {}: accelerators not checked)",
            vmm.id()
        );
        return Ok(());
    }
    must(
        out.contains("accelerator 1 `fake`: 1 model, 1 GiB device memory"),
        "`rhizo up --accelerator fake` registers the fake engine",
        "`accelerator 1 `fake`: 1 model, 1 GiB device memory` in `rhizo accel ls`",
    )?;
    let started = |out: String| {
        out.split("cell ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_default()
            .to_string()
    };
    let cell = started(ok(&[
        "run",
        "idle",
        "--detach",
        "--accel",
        "fake:infer",
        "--accel-mem",
        "1G",
    ])?);
    let out = ok(&["accel", "ls"])?;
    let row = out
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some(cell.as_str()))
        .unwrap_or_default();
    let words: Vec<&str> = row.split_whitespace().collect();
    must(
        words.get(2) == Some(&cell.as_str()) && row.contains("1 GiB"),
        "`rhizo accel ls` shows the fake device bound to the cell's domain with 1 GiB reserved",
        &format!("a row `G {cell} {cell} 1 GiB ...`"),
    )?;
    let grant = words.first().copied().unwrap_or_default().to_string();
    let out = ok(&["grants", &cell])?;
    must(
        out.contains("accelerator 1 [infer] as /run/rhizo/accel/chat"),
        "`rhizo grants` lists the accelerator handle",
        "`accelerator 1 [infer] as /run/rhizo/accel/chat`",
    )?;
    let out = ok(&["audit", "tail", "--kind", "granted"])?;
    must(
        out.contains(&format!("grant {grant}: accelerator `fake` to cell {cell}")),
        "`rhizo audit tail` shows the accelerator handle the host gave",
        &format!("a `granted` line with `grant {grant}: accelerator `fake` to cell {cell}`"),
    )?;
    ok(&["revoke", &grant])?;
    let out = ok(&["accel", "ls"])?;
    must(
        !out.lines()
            .any(|l| l.split_whitespace().nth(1) == Some(cell.as_str())),
        "a revoked accelerator handle leaves `rhizo accel ls`",
        &format!("no row of cell {cell}"),
    )?;
    let out = ok(&["audit", "tail", "--kind", "revoked"])?;
    must(
        out.contains(&format!("grant {grant} ")),
        "`rhizo audit tail` shows the revoked accelerator handle",
        &format!("a `revoked` line with `grant {grant}`"),
    )?;
    // The host grants one to the running cell (`rhizo grant accel`, task
    // 1.7), and a second one beyond the device's budget is refused and
    // audited as the tree's refusals are.
    let grant_accel = |label: &str| {
        ok(&[
            "grant",
            "accel",
            "1",
            "--to",
            &cell,
            "--rights",
            "infer",
            "--label",
            label,
            "--accel-mem",
            "1G",
        ])
    };
    let out = grant_accel("gpu")?;
    let entry = format!("to cell {cell}: accelerator 1 [infer] as /run/rhizo/accel/gpu");
    must(
        out.contains(&entry),
        "`rhizo grant accel` reports the grant",
        &format!("`granted G {entry}`"),
    )?;
    let out = ok(&["accel", "ls"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().nth(1) == Some(cell.as_str()) && l.contains("1 GiB")),
        "`rhizo accel ls` shows the handle `rhizo grant accel` gave",
        &format!("a row `G {cell} {cell} 1 GiB ...`"),
    )?;
    must(
        grant_accel("more").is_err(),
        "`rhizo grant accel` beyond what the device has left is refused",
        "a failure",
    )?;
    // The kernel sends the record unasked, right after the reply: it may
    // reach the host's log after `audit tail` reads it.
    let why = format!("grant to cell {cell}: beyond what accelerator `fake` has left to give");
    let deadline = Instant::now() + Duration::from_secs(10);
    let out = loop {
        let out = ok(&["audit", "tail", "--kind", "tree-denied"])?;
        if out.contains(&why) || Instant::now() > deadline {
            break out;
        }
        thread::sleep(Duration::from_millis(100));
    };
    must(
        out.contains(&why),
        "`rhizo audit tail` shows the refused accelerator grant",
        &format!("a `tree-denied` line with `{why}`"),
    )?;
    ok(&["kill", &cell])?;
    let out = ok(&[
        "run",
        "accel",
        "--accel",
        "fake:infer",
        "--accel-mem",
        "1K",
        "--accel-sessions",
        "1",
        "--",
        "chat",
        "chat",
    ])?;
    let lines: Vec<&str> = out.lines().filter(|l| !l.starts_with("[rhizo]")).collect();
    must(
        lines.len() == 5
            && lines[0].starts_with("tokens ")
            && lines[0].split(' ').count() == 9
            && lines[2] == "big 122"
            && lines[3] == "second 122"
            && lines[4].starts_with("after "),
        "a cell started with `--accel fake:infer` chats with the fake model, within its budget",
        "`tokens` (8), `more`, `big 122`, `second 122`, `after`",
    )
}

/// What [`sessions_across_restart`] uses of [`check`].
pub(super) struct Restart<'a> {
    pub(super) ok: &'a dyn Fn(&[&str]) -> Result<String>,
    pub(super) must: &'a dyn Fn(bool, &str, &str) -> Result,
    pub(super) refused: &'a dyn Fn(&[&str]) -> Result,
    pub(super) started: &'a dyn Fn(String) -> String,
    /// `rhizo up` again, once the VM is down.
    pub(super) up: &'a dyn Fn() -> Result<String>,
    /// `rhizo attach` to a cell, read up to a line that starts with the
    /// second argument.
    pub(super) attach_until: &'a dyn Fn(&str, &str) -> Result<String>,
    pub(super) files: &'a Path,
}

/// A raw client of `rhizo up`'s socket asks for cell `cell`'s output
/// under identifier `id`: the kernel's `Done`, or its refusal.
pub(super) fn watch_on(stream: &mut UnixStream, id: u32, cell: &str) -> Result<Message> {
    let cell = cell.parse().map_err(|_| format!("no cell `{cell}`"))?;
    stream
        .write_all(&Request::Output(cell).encode(id))
        .map_err(|e| e.to_string())?;
    read_reply(stream, id)
}

/// Reads output frames from `stream` until one holds `text`.
pub(super) fn output_with(stream: &mut UnixStream, text: &str) -> Result {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let (mut decoder, mut seen) = (Decoder::any_version(), Vec::new());
    let mut buf = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("no `{text}`: {e}"))?;
        if n == 0 {
            return Err(format!("no `{text}`: the socket closed"));
        }
        for &byte in &buf[..n] {
            if let Some(Item::Frame(f)) = decoder.push(byte)
                && let Ok(Message::Output { data, .. }) = Message::decode(&f)
            {
                seen.extend(data);
                if String::from_utf8_lossy(&seen).contains(text) {
                    return Ok(());
                }
            }
        }
    }
}

/// Watches that end with their client (change `end-watches`, spec
/// `control-plane`), on `ballast await` with 1 MiB:
/// - output printed while nobody watches, after two watches closed, is
///   shown once by the next `attach`, then the end;
/// - output a live watcher saw is not shown by a later `attach`;
/// - a scoped client's 9th `output` on a cell is refused, the operator's
///   still accepted up to its 16th and refused at its 17th; once all
///   closed, the operator's is accepted again, as their unwatches took
///   them out of the kernel's list.
pub(super) fn watches_end(
    r: &Restart,
    socket: &Path,
    scope: &dyn Fn(&str) -> Result<Scope>,
) -> Result {
    let (ok, must) = (r.ok, r.must);
    let connect = || UnixStream::connect(socket).map_err(|e| e.to_string());
    let accepted = |m: Result<Message>| matches!(m, Ok(Message::Done { .. }));
    let refused = |m: Result<Message>| {
        matches!(
            m,
            Ok(Message::Failed {
                error: rhizo_control::Error::Invalid,
                ..
            })
        )
    };
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    let grant = |cell: &str, label: &str| {
        ok(&[
            "grant", "cell", &idle, "--to", cell, "--rights", "observe", "--label", label,
        ])
    };
    let ballast = || -> Result<String> {
        let cell = (r.started)(ok(&["run", "ballast", "--detach", "--", "await", "1"])?);
        (r.attach_until)(&cell, "filled")?;
        Ok(cell)
    };
    // Two closed watches, then the cell prints and ends.
    let cell = ballast()?;
    for id in [1, 2] {
        must(
            accepted(watch_on(&mut connect()?, id, &cell)),
            "an `output` on a running cell is accepted",
            "`Done`",
        )?;
    }
    grant(&cell, "go")?;
    grant(&cell, "check")?;
    let shown = (r.attach_until)(&cell, "[rhizo] cell")?;
    must(
        shown.matches("wrote").count() == 1
            && shown.matches("checked").count() == 1
            && shown.ends_with(&format!("[rhizo] cell {cell} exited 0\n")),
        "output while nobody watched, after two closed watches, is shown once, then the end",
        "`wrote` and `checked` once each, then `[rhizo] cell N exited 0`",
    )?;
    // A live watcher saw it: a later `attach` does not show it.
    let cell = ballast()?;
    let mut live = connect()?;
    must(
        accepted(watch_on(&mut live, 1, &cell)),
        "a live watch",
        "`Done`",
    )?;
    must(
        accepted(watch_on(&mut connect()?, 1, &cell)),
        "a watch that closes",
        "`Done`",
    )?;
    grant(&cell, "go")?;
    output_with(&mut live, "wrote")?;
    drop(live);
    grant(&cell, "check")?;
    let shown = (r.attach_until)(&cell, "[rhizo] cell")?;
    must(
        !shown.contains("wrote") && shown.contains("checked"),
        "output a live watcher saw is not shown to a later `attach`",
        "`checked` and no `wrote`",
    )?;
    // Bounds: 8 for a scoped client, 16 in all.
    let cell = ballast()?;
    let scoped = scope(&cell)?;
    let mut held = Vec::new();
    for n in 1..=9 {
        let mut stream = scoped.connect()?;
        let reply = watch_on(&mut stream, n, &cell);
        must(
            if n <= 8 {
                accepted(reply)
            } else {
                refused(reply)
            },
            "a scoped client's 9th watch of a cell is refused",
            "8 accepted, the 9th `Invalid`",
        )?;
        held.push(stream);
    }
    for n in 9..=17 {
        let mut stream = connect()?;
        let reply = watch_on(&mut stream, n, &cell);
        must(
            if n <= 16 {
                accepted(reply)
            } else {
                refused(reply)
            },
            "the operator's watches go on to 16, and the 17th is refused",
            "8 more accepted, the 17th `Invalid`",
        )?;
        held.push(stream);
    }
    drop(held);
    drop(scoped);
    // The unwatches race the next request: wait for them.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut again = connect()?;
    let mut n = 100;
    while !accepted(watch_on(&mut again, n, &cell)) {
        must(
            Instant::now() < deadline,
            "closed watches leave the kernel's list",
            "an `output` accepted again once the 16 closed",
        )?;
        thread::sleep(Duration::from_millis(50));
        n += 1;
    }
    drop(again);
    ok(&["kill", &cell])?;
    ok(&["kill", &idle])?;
    Ok(())
}

/// Tracked and diff saves (spec `control-plane`, "Diff save" and "Diff
/// load", task 3.1 of `diff-save`): `ballast await` with 8 MiB is saved
/// with `--track`, resumed, made to write one page (granted `go`),
/// suspended and saved with `--since`, then again with `--since` that
/// diff (a chain). The first diff is under half the whole file; a base
/// that is not the last tracked save, or no tracked save, is refused; a
/// diff whose base is not in reach is refused. The cell killed, the last
/// diff loads, rebuilt on the host, and the loaded cell, granted `check`
/// once resumed, reads its memory back as the killed one had it.
pub(super) fn diff_saves(r: &Restart) -> Result {
    let (ok, must, refused) = (r.ok, r.must, r.refused);
    let path = |name: &str| r.files.join(name).to_string_lossy().into_owned();
    let size = |name: &str| std::fs::metadata(r.files.join(name)).map_or(0, |m| m.len());
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    let cell = (r.started)(ok(&["run", "ballast", "--detach", "--", "await"])?);
    (r.attach_until)(&cell, "filled")?;
    ok(&["suspend", &cell])?;
    ok(&["save", &cell, &path("plain.rhz")])?;
    refused(&[
        "save",
        &cell,
        &path("never.rhz"),
        "--since",
        &path("plain.rhz"),
    ])?;
    ok(&["save", &cell, &path("first.rhz"), "--track"])?;
    ok(&["resume", &cell])?;
    ok(&[
        "grant",
        "cell",
        &idle,
        "--to",
        &cell,
        "--rights",
        "observe,message",
        "--label",
        "go",
    ])?;
    (r.attach_until)(&cell, "wrote")?;
    ok(&["suspend", &cell])?;
    let out = ok(&[
        "save",
        &cell,
        &path("diff.rhz"),
        "--since",
        &path("first.rhz"),
    ])?;
    must(
        out.contains(&format!("a diff of {}", path("first.rhz")))
            && 2 * size("diff.rhz") < size("first.rhz"),
        "`rhizo save --since` writes a diff of the tracked save, under half of it",
        "`saved N to FILE (... MiB, a diff of BASE)`, under half of BASE's size",
    )?;
    refused(&[
        "save",
        &cell,
        &path("never.rhz"),
        "--since",
        &path("first.rhz"),
    ])?;
    ok(&[
        "save",
        &cell,
        &path("diff2.rhz"),
        "--since",
        &path("diff.rhz"),
    ])?;
    ok(&["kill", &cell])?;
    let alone = r.files.join("alone");
    std::fs::create_dir_all(&alone)
        .and_then(|()| std::fs::copy(r.files.join("diff2.rhz"), alone.join("diff2.rhz")))
        .map_err(|e| format!("cannot copy diff2.rhz: {e}"))?;
    refused(&["load", &alone.join("diff2.rhz").to_string_lossy()])?;
    refused(&[
        "load",
        &alone.join("diff2.rhz").to_string_lossy(),
        "--base",
        &alone.to_string_lossy(),
    ])?;
    let out = ok(&[
        "load",
        &alone.join("diff2.rhz").to_string_lossy(),
        "--base",
        &r.files.to_string_lossy(),
        "--bind",
        &format!("go={idle}"),
    ])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .ok_or_else(|| String::from("`rhizo load` names no cell"))?;
    // Without rights stated, `observe`, whatever else the file asks for
    // (change `bind-states-the-rights`).
    let line = format!("go on cell {idle}: observe (the file asked for observe,message)\n");
    must(
        out.contains(&line),
        "`rhizo load --bind` without rights gives `observe`",
        &line,
    )?;
    // Spec `control-plane`, "A file saved and loaded" (change
    // `record-saved-files`): the same digest in both records.
    let out = ok(&["audit", "tail"])?;
    let recorded = |kind: &str, file: &Path| -> Option<(String, String)> {
        let file = format!("\"file\":{:?}", file.to_string_lossy());
        let line = (out.lines().rev()).find(|l| l.contains(kind) && l.contains(&file))?;
        let digest = line.split_once("\"digest\":\"")?.1.get(..128)?;
        Some((digest.into(), line.into()))
    };
    let saved = recorded("host saved", &r.files.join("diff2.rhz"));
    let back = recorded("host loaded", &alone.join("diff2.rhz"));
    // The CRC-32C of what crossed: the kernel names the one the rebuilt
    // diff ends in, `rhizo` both that and the one the kernel's diff ended
    // in (design D3 and D4 of `record-saves-in-the-kernel`).
    let crc = |of: &Option<(String, String)>| -> Option<String> {
        let (_, crc) = of.as_ref()?.1.split_once("\"crc\":\"")?;
        crc.get(..8).map(String::from)
    };
    let (sent, taken) = (crc(&saved), crc(&back));
    let whole = std::fs::read(r.files.join("diff2.rhz")).unwrap_or_default();
    let ends = (whole.last_chunk()).map(|&c| format!("{:08x}", u32::from_le_bytes(c)));
    must(
        taken.as_ref().is_some_and(|crc| {
            let named = format!("crc {crc}: load a cell, ");
            out.lines()
                .any(|l| l.contains(" created ") && l.contains(&named))
        }) && sent.is_some()
            && sent != ends
            && taken != ends,
        "the kernel's record of a load and `rhizo`'s name one CRC-32C",
        "a `created` line with the `crc` of the `host loaded` one, and neither \
         that nor the `host saved` one's the CRC-32C the diff's file ends in",
    )?;
    // The diff crossed once: the kernel's own record of it, too (D3).
    must(
        sent.as_ref().is_some_and(|crc| {
            let named = format!("save --track --since of cell {cell}, ");
            let of = |l: &&str| l.contains(&named) && l.contains(&format!(" crc {crc}, to "));
            out.lines().filter(of).count() == 1
        }),
        "the kernel's record of a save and `rhizo`'s name one CRC-32C",
        "one `saved` line of the kernel with the `crc` of the `host saved` one",
    )?;
    must(
        saved.zip(back).is_some_and(|((s, from), (l, to))| {
            s == l
                && from.contains(&format!("\"cell\":{cell},"))
                && to.contains(&format!("\"cells\":[{loaded}]"))
        }),
        "`rhizo audit tail` shows the file saved and loaded, with one digest",
        "a `host saved` and a `host loaded` line naming the cells, the files and the same digest",
    )?;
    ok(&["resume", &loaded])?;
    let grants = ok(&["grants"])?;
    must(
        grants.lines().any(|l| {
            l.split_whitespace().nth(1) == Some(loaded.as_str())
                && l.contains(&format!("cell {idle} [observe] as "))
        }),
        "a handle bound without rights holds `observe` alone",
        &format!("cell {loaded} holding `cell {idle} [observe]`"),
    )?;
    ok(&[
        "grant", "cell", &idle, "--to", &loaded, "--rights", "observe", "--label", "check",
    ])?;
    (r.attach_until)(&loaded, "checked")?;
    ok(&["kill", &idle])?;
    Ok(())
}

/// Model sessions across `rhizo down` and `rhizo up` (spec
/// `accelerators`, "Saved and loaded across a restart", task 2.5 of
/// `add-accelerators`): a cell whose session on the fake took a context
/// is saved, the VM restarted, and its file loaded with `--bind-accel`;
/// resumed, it goes on as a cell never saved does (the same tokens), its
/// binding audited; the console says at the power off that nothing was
/// prefilled again. Labels its snapshot does not record, and accelerators
/// not registered, are refused; a handle beyond what the accelerator has
/// left leaves the cell suspended again.
pub(super) fn sessions_across_restart(r: &Restart) -> Result {
    let (ok, must) = (r.ok, r.must);
    let line = |out: &str| {
        out.lines()
            .find(|l| l.starts_with("tokens "))
            .unwrap_or_default()
            .to_string()
    };
    let expected = line(&ok(&[
        "run",
        "accel",
        "--accel",
        "fake:infer",
        "--",
        "fork",
        "chat",
    ])?);
    let handle = ["--accel", "fake:infer", "--accel-kv", "64M"];
    let mut words = vec!["run", "accel", "--detach"];
    words.extend(handle);
    words.extend(["--", "await", "chat"]);
    let saved = (r.started)(ok(&words)?);
    (r.attach_until)(&saved, "ready")?;
    ok(&["suspend", &saved])?;
    let file = r.files.join("sessions.rhz").to_string_lossy().into_owned();
    ok(&["save", &saved, &file])?;
    ok(&["down"])?;
    (r.up)()?;
    (r.refused)(&["load", &file, "--bind-accel", "nothing=fake"])?;
    (r.refused)(&["load", &file, "--bind-accel", "chat=none"])?;
    let out = ok(&[
        "load",
        &file,
        "--bind-accel",
        "chat=fake",
        "--accel-kv",
        "64M",
    ])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .unwrap_or_default();
    ok(&["resume", &loaded])?;
    let idle = (r.started)(ok(&["run", "idle", "--detach"])?);
    ok(&[
        "grant", "cell", &idle, "--to", &loaded, "--rights", "observe", "--label", "go",
    ])?;
    let out = ok(&["attach", &loaded])?;
    must(
        !expected.is_empty() && line(&out) == expected && out.contains(" exited 0"),
        "a model session loaded with `--bind-accel` goes on as one never saved",
        &format!("`{expected}` and `exited 0`"),
    )?;
    let out = ok(&["audit", "tail", "--kind", "granted"])?;
    must(
        out.contains(&format!("accelerator `fake` to cell {loaded}"))
            && out.contains("label `chat` (bound at load)"),
        "`rhizo audit tail` shows the accelerator handle bound at the load",
        "a `granted` line with `label `chat` (bound at load)`",
    )?;
    // A handle the accelerator refuses at the resume: the cell is
    // suspended again, holding none.
    let out = ok(&[
        "load",
        &file,
        "--bind-accel",
        "chat=fake",
        "--accel-mem",
        "2G",
    ])?;
    let late = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .map(String::from)
        .unwrap_or_default();
    (r.refused)(&["resume", &late])?;
    let out = ok(&["ps"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().next() == Some(late.as_str()) && l.contains("suspended")),
        "a loaded cell whose accelerator binding is refused at its resume is suspended again",
        &format!("a line `{late} suspended ...`"),
    )?;
    for c in [&idle, &loaded, &late] {
        ok(&["kill", c])?;
    }
    let _ = std::fs::remove_file(&file);
    Ok(())
}
