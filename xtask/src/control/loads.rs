//! Parts of the `control` step: loads that fail, wait or run out of memory.

use super::*;

/// Loads of module files that must fail (change `warm-up-at-load`, design
/// D4), made from one that `rhizo module build` wrote by changing its
/// manifest: each names its reason and leaves no module and no cell.
pub(super) fn failing_loads(
    cache: &Path,
    files: &Path,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
    refused: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let wheel = crate::hostnet::wheel(&[
        (
            "rhizo_odd/__init__.py",
            b"print('imported odd', flush=True)\n",
        ),
        ("rhizo_odd/ends.py", b"import os\nos._exit(7)\n"),
        ("rhizo_odd/hangs.py", b"while True: pass\n"),
        (
            "rhizo_odd/eats.py",
            b"held = []\nwhile True: held.append(b'x' * (1 << 20))\n",
        ),
    ]);
    let lock = pinned_wheel(cache, files, "odd", &wheel)?;
    let (lock, out) = (lock.to_string_lossy(), files.to_string_lossy());
    let words = [
        "module",
        "build",
        &lock,
        "--name",
        "odd",
        "--version",
        "1.0",
        "--import",
        "rhizo_odd",
        "--out",
        &out,
        "--offline",
    ];
    ok(&words)?;
    let built = std::fs::read(files.join("odd-1.0.rzmod")).map_err(|e| e.to_string())?;
    let (contents, manifest) = split_module(&built)?;
    let line = |key: &str| {
        let line = manifest.lines().find(|l| l.starts_with(key));
        line.ok_or_else(|| format!("no `{key}` in the manifest:\n{manifest}"))
    };
    let (warm_up, tree, python) = (line("warm_up")?, line("tree_digest")?, line("python")?);
    let other_tree = format!("tree_digest = \"{}\"", "ab".repeat(32));
    let path = files.join("changed-1.0.rzmod");
    let path = path.to_string_lossy();
    // A cell without a limit, which takes new memory all the time: no load
    // may stop it.
    let source = "import time\nn = 0\nwhile True:\n    held = b'x' * (1 << 20)\n    \
                  n += 1\n    print('tick', n, flush=True)\n    time.sleep(0.05)\n";
    let file = format!("/app/ticks.py={source}");
    let ticks = [
        "run",
        "python",
        "--detach",
        "--file",
        &file,
        "--",
        "/app/ticks.py",
    ];
    let other = cell_in(&ok(&ticks)?)?.to_string();
    let its = std::cell::RefCell::new(String::new());
    let mut other_output = Chat::start(rhizo, state, &["attach", &other], &its)?;
    other_output.until("tick")?;
    // The cells that have not ended, and the memory free in MiB.
    let held = || -> Result<(String, f64)> {
        let out = ok(&["stats"])?;
        let read = |out: &str| {
            let (cells, _) = out.split_once(" templates")?;
            let free = out.split_once("memory: ")?.1.split(' ').next()?;
            Some((cells.into(), free.parse().ok()?))
        };
        read(&out).ok_or_else(|| format!("`rhizo stats` said:\n{out}"))
    };
    let (cells, _) = held()?;
    // What the first leaves is the kernel's to keep (its table of ended
    // cells); the next ones take no more than a row.
    let mut free = None;
    for (changes, imported, why) in [
        (
            &[(warm_up, "warm_up = \"rhizo_odd.ends\"")][..],
            true,
            "ended before `warm`",
        ),
        (
            &[(warm_up, "warm_up = \"rhizo_odd.hangs\"")],
            true,
            "took too long before `warm`",
        ),
        // More than it may take ends it alone, and what it took is free
        // again.
        (
            &[(warm_up, "warm_up = \"rhizo_odd.eats\"")],
            true,
            "ended before `warm`",
        ),
        (
            &[(tree, &other_tree)],
            false,
            "not the one its manifest names",
        ),
        (
            &[(tree, &other_tree), (python, "python = \"3.12.0\"")],
            false,
            "built with Python 3.12.0, this VM has 3.",
        ),
    ] {
        let mut text = manifest.to_string();
        for (from, to) in changes {
            text = text.replace(from, to);
        }
        std::fs::write(&*path, joined_module(contents, &text)).map_err(|e| e.to_string())?;
        let load = ["module", "load", &path, "--unsigned", "--deadline", "10s"];
        let out = refused(&load)?;
        let late = "not done in 10s (`--deadline` gives it more)";
        if !out.contains(why)
            || out.contains("imported odd") != imported
            || out.contains(late) != why.starts_with("took too long")
        {
            return Err(format!("a load that should say `{why}` said:\n{out}"));
        }
        let ((after, now), modules) = (held()?, ok(&["module", "list"])?);
        let least = *free.get_or_insert(now) - 4.0;
        if after != cells || now < least || modules.contains("odd ") {
            return Err(format!(
                "after `{why}`: {after} and {now} MiB free, before {cells} and at least {least}; \
                 modules:\n{modules}"
            ));
        }
    }
    while other_output.lines.try_recv().is_ok() {}
    other_output
        .until("tick")
        .map_err(|e| format!("a cell beside the loads stopped: {e}"))?;
    left_behind(&other, "running", ok)?;
    let (cells, before) = held()?;
    // `rhizo` killed while the packages are imported ends no cell itself: the
    // kernel does, soon after the deadline the load had.
    let text = manifest.replace(warm_up, "warm_up = \"rhizo_odd.hangs\"");
    std::fs::write(&*path, joined_module(contents, &text)).map_err(|e| e.to_string())?;
    let log = std::cell::RefCell::new(String::new());
    let load = ["module", "load", &path, "--unsigned", "--deadline", "3s"];
    let mut client = Chat::start(rhizo, state, &load, &log)?;
    client.until("[load] imported odd")?;
    client.child.kill().map_err(|e| e.to_string())?;
    let (during, left) = held()?;
    if during == cells {
        return Err("a load killed at its import had no cell".into());
    }
    // Nothing is set aside for it: what it has not taken is free for others.
    if left < before / 2.0 {
        return Err(format!(
            "a load leaves {left} MiB of the {before} that were free"
        ));
    }
    let end = Instant::now() + Duration::from_secs(30);
    while held()?.0 != cells {
        if Instant::now() > end {
            return Err("the cell of a load that was killed is still there".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(&*path);
    big_cells(files, (rhizo, state), ok)
}

/// Cells without a memory limit that hold much of it (change
/// `finite-default-limits`): one goes on through the load of module `odd`
/// although it holds more than three quarters of what was free, and one
/// loaded from a file with more than the rule allows keeps all it held and
/// gets no more.
pub(super) fn big_cells(
    files: &Path,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let free = || free_mib(ok);
    let python = |name: &str, source: &str| -> Result<String> {
        let (path, file) = (
            format!("/app/{name}.py"),
            format!("/app/{name}.py={source}"),
        );
        let run = ["run", "python", "--detach", "--file", &file, "--", &path];
        Ok(cell_in(&ok(&run)?)?.to_string())
    };
    let most = free()? * 6 / 10;
    let big = python(
        "big",
        &format!(
            "import time\nheld = b'x' * ({most} << 20)\nn = 0\nwhile True:\n    \
             new = b'x' * (1 << 20)\n    n += 1\n    print('tick', n, flush=True)\n    \
             time.sleep(0.05)\n"
        ),
    )?;
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &["attach", &big], &log)?;
    output.until("tick")?;
    let left = free()?;
    if most <= left / 4 * 3 {
        return Err(format!(
            "a cell of {most} MiB leaves {left}: too much to show anything"
        ));
    }
    let odd = files.join("odd-1.0.rzmod");
    ok(&["module", "load", &odd.to_string_lossy(), "--unsigned"])?;
    while output.lines.try_recv().is_ok() {}
    output
        .until("tick")
        .map_err(|e| format!("a big cell stopped at a load: {e}"))?;
    drop(output);
    left_behind(&big, "running", ok)?;
    ok(&["module", "unload", "odd@1.0"])?;

    const HELD: u64 = 24;
    let kept = python(
        "kept",
        &format!(
            "import time\nheld = b'x' * ({HELD} << 20)\nprint('ready', flush=True)\n\
             while not any(open('/run/rhizo/generation', 'rb').read()): time.sleep(0.05)\n\
             print('whole', held.count(b'x') == len(held), flush=True)\n\
             try:\n    new = b'y' * (1 << 20)\n    print('got more', flush=True)\n\
             except MemoryError: print('refused more', flush=True)\n\
             while True: time.sleep(1)\n"
        ),
    )?;
    let mut output = Chat::start(rhizo, state, &["attach", &kept], &log)?;
    output.until("ready")?;
    drop(output);
    ok(&["suspend", &kept])?;
    let file = files.join("kept.rhz");
    let path = file.to_string_lossy();
    ok(&["save", &kept, &path])?;
    ok(&["kill", &kept])?;
    let size = std::fs::metadata(&file).map_err(|e| e.to_string())?.len() >> 20;
    // Executables nobody runs, which the VM keeps loaded, go as memory is
    // short, and only as much of them as is missing: cells of more than is
    // free are made, and killed, until one is refused. Less than 1 MiB is
    // kept then, or the loaded cell would find its room.
    loop {
        let more = format!("{}M", free()? + 1);
        let Ok(out) = ok(&["run", "idle", "--detach", "--mem", &more]) else {
            break;
        };
        ok(&["kill", &cell_in(&out)?.to_string()])?;
    }
    // Room for the file's pages, which come once and become the cell's own,
    // and little more.
    let own = format!("{}M", free()? - (size + 6));
    let other = cell_in(&ok(&["run", "idle", "--detach", "--mem", &own])?)?.to_string();
    let out = ok(&["load", &path])?;
    let loaded = out
        .split_once(" as suspended cell ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .ok_or_else(|| format!("`rhizo load` said:\n{out}"))?;
    ok(&["resume", loaded])?;
    let mut output = Chat::start(rhizo, state, &["attach", loaded], &log)?;
    output
        .until("whole True")
        .and_then(|_| output.until("refused more"))
        .map_err(|e| format!("a cell loaded with more than the rule allows: {e}"))?;
    drop(output);
    let left = free()?;
    if left < 1 || 3 * left >= HELD {
        return Err(format!(
            "{left} MiB free beside a loaded cell of {HELD}: the rule, and no more, refuses it 1"
        ));
    }
    for cell in [loaded, &other] {
        ok(&["kill", cell])?;
    }
    let _ = std::fs::remove_file(&file);
    out_of_memory("a cell without a memory limit", (rhizo, state), ok)
}

/// `rhizo run` prints why a cell ended for want of memory and names `--mem`,
/// and the audit record of its end says it: a cell that holds 60 % of the
/// free memory writes all of it over and over, so it copies it once the host
/// forked it, until it is refused for `why` (change `finite-default-limits`,
/// design D6). Its copy, which its generation tells apart, writes no more:
/// else either could be the one refused. The cell goes on once it is refused
/// the memory to look, which comes as an error it can catch.
pub(super) fn out_of_memory(
    why: &str,
    (rhizo, state): (&Path, &Path),
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let source = format!(
        "/app/writes.py=import os, time\nheld = bytearray({} << 20)\nstep = 1 << 20\n\
         new = b'x' * (step >> 12)\n\
         def read():\n    f = os.open('/run/rhizo/generation', os.O_RDONLY)\n    \
         try: return os.read(f, 8)\n    finally: os.close(f)\n\
         mine = read()\ndef copy():\n    \
         try: return read() != mine\n    except OSError: return False\n\
         print('held', flush=True)\nwhile True:\n    \
         for at in range(0, len(held), step):\n        \
         while copy(): time.sleep(1)\n        \
         held[at:at + step:4096] = new\n",
        free_mib(ok)? * 6 / 10
    );
    let run = ["run", "python", "--file", &source, "--", "/app/writes.py"];
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &run, &log)?;
    let cell = cell_in(&output.until("held")?)?.to_string();
    let copy = ok(&["fork", &cell])?;
    ends_for(why, &cell, &mut output, ok)?;
    let copy = copy.split(['[', ']']).nth(1).unwrap_or_default();
    ok(&["kill", copy])?;
    // At its own limit, with a stack that grows: nested tuples, looked
    // through in C, allocate nothing else.
    let source = "/app/deep.py=nest = ()\nfor _ in range(9000): nest = (nest,)\nheld = []\n\
         for size in (1 << 20, 1 << 17):\n    try:\n        \
         while True: held.append(bytearray(size))\n    except MemoryError: pass\n\
         print('held', flush=True)\nisinstance(1, nest)\nprint('still there')\n";
    let run = [
        "run",
        "--mem",
        "64M",
        "python",
        "--file",
        source,
        "--",
        "/app/deep.py",
    ];
    let log = std::cell::RefCell::new(String::new());
    let mut output = Chat::start(rhizo, state, &run, &log)?;
    let cell = cell_in(&output.until("held")?)?.to_string();
    ends_for("it reached its own limit of 64 MiB", &cell, &mut output, ok)
}

/// `output`, of `rhizo run`, ends with `cell` out of memory for `why`, and
/// so says its audit record.
pub(super) fn ends_for(
    why: &str,
    cell: &str,
    output: &mut Chat<'_>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let faulted = format!("[rhizo] cell {cell} faulted");
    let reason = format!("[rhizo] cell {cell} ran out of memory: {why}");
    let said = output
        .until(&faulted)
        .and_then(|_| output.until(&reason))
        .map_err(|e| format!("a cell refused memory: {e}"))?;
    let record = ok(&["audit", "tail", "--cell", cell, "--kind", "ended"])?;
    if !said.contains("`--mem`") || !record.contains(&format!("out of memory: {why}")) {
        return Err(format!(
            "a cell refused memory: {said}and its record: {record}"
        ));
    }
    Ok(())
}

/// The free memory `rhizo stats` shows, in MiB.
pub(super) fn free_mib(ok: &dyn Fn(&[&str]) -> Result<String>) -> Result<u64> {
    let out = ok(&["stats"])?;
    let free = out
        .split_once("memory: ")
        .and_then(|(_, r)| r.split('.').next()?.parse().ok());
    free.ok_or_else(|| format!("`rhizo stats` said:\n{out}"))
}

/// Spec `control-plane`, "Cells that wait for a parent" and "Waiting cells
/// and changes of their parent" (change `bound-waiting-loads`): `ok` runs
/// `rhizo` as the operator, and a client scoped to a cell loads cells that
/// it never resumes.
pub(super) fn waiting_loads(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    use std::os::fd::AsRawFd;
    let expect = |got: Result<Body>, what: &str, why: &str| match got {
        Err(message) if message.contains(why) => Ok(()),
        got => Err(format!("{what}: not refused with `{why}`: {got:?}")),
    };
    let run = |more: &[&str]| -> Result<u32> {
        cell_in(&ok(&[
            &["run", "idle", "--detach", "--sockets", "0"],
            more,
        ]
        .concat())?)
    };
    // A file of an idle cell, and one of over 4 MiB.
    let path = |name: &str| {
        std::env::temp_dir().join(format!("rhizo-waiting-{name}-{}.rhz", std::process::id()))
    };
    let (small, large) = (path("small"), path("large"));
    let save = |cell: u32, to: &Path| -> Result<u64> {
        ok(&["save", &cell.to_string(), &to.to_string_lossy()])?;
        ok(&["kill", &cell.to_string()])?;
        std::fs::metadata(to)
            .map(|m| m.len())
            .map_err(|e| e.to_string())
    };
    let idle = run(&[])?;
    ok(&["suspend", &idle.to_string()])?;
    let small_size = save(idle, &small)?;
    let holds = cell_in(&ok(&["run", "scoped", "--detach", "--", "hold", "4"])?)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let large_size = loop {
        ok(&["suspend", &holds.to_string()])?;
        ok(&["save", &holds.to_string(), &large.to_string_lossy()])?;
        let size = std::fs::metadata(&large).map_err(|e| e.to_string())?.len();
        if size > 4 << 20 {
            break save(holds, &large)?;
        }
        if Instant::now() > deadline {
            return Err(format!("the cell that writes 4 MiB saved {size} bytes"));
        }
        ok(&["resume", &holds.to_string()])?;
        thread::sleep(Duration::from_millis(50));
    };
    // One to be a root with an egress of its own waits for no parent: it
    // stays as other cells end, below.
    let alone = cell_in(&ok(&[
        "load",
        &small.to_string_lossy(),
        "--egress",
        "full",
    ])?)?;
    let mut next = 300;
    let request = |parent, size, port| Request::Load {
        size,
        template: false,
        host: rhizo_control::Host {
            ip: [10, 0, 2, 2],
            port,
            token: 1,
        },
        placement: Placement {
            parent,
            limits: rhizo_control::Limits {
                memory: 1 << 20,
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
    let mut load = |stream: &mut UnixStream, parent: u32, size: u64, from: &std::fs::File| {
        next += 1;
        ask(
            stream,
            next,
            &request(parent, size, 9),
            Some(from.as_raw_fd()),
        )
    };
    let open = |p: &Path| std::fs::File::open(p).map_err(|e| e.to_string());
    let loaded = |got: Result<Body>| match got {
        Ok(Body::Cell(id)) => Ok(id),
        got => Err(format!("a load with room: {got:?}")),
    };

    let top = run(&["--mem", "8M", "--cells", "4"])?;
    let place = top.to_string();
    let parent = run(&["--parent", &place, "--mem", "2M", "--cells", "2"])?;
    let scope = Scope::start(rhizo, state, top)?;
    let mut stream = scope.connect()?;
    let stream = &mut stream;
    let first = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    let second = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    let full = format!("cell {parent} has room for 2 more cells, and 2 wait for it already");
    let got = load(stream, parent, small_size, &open(&small)?)?;
    expect(got, "a third cell for room for two", &full)?;
    if let Err(why) = ask(stream, 1, &Request::Kill(first), None)? {
        return Err(format!("kill of a waiting cell: {why}"));
    }
    // Too large for what the parent has free; the kernel, asked by the
    // operator, does not connect for it.
    let why = "wait for it, and this file is 3.0 MiB";
    let wide = path("wide");
    let file = std::fs::File::create_new(&wide).map_err(|e| e.to_string())?;
    file.set_len(3 << 20).map_err(|e| e.to_string())?;
    let got = load(stream, parent, 3 << 20, &open(&wide)?)?;
    let _ = std::fs::remove_file(&wide);
    expect(got, "a load over the free memory", why)?;
    let own = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.set_nonblocking(true).map(|()| l))
        .map_err(|e| e.to_string())?;
    let port = own.local_addr().map_err(|e| e.to_string())?.port();
    let mut operator = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    let got = ask(&mut operator, 1, &request(parent, 3 << 20, port), None)?;
    expect(got, "the operator's load over the free memory", why)?;
    if own.accept().is_ok() {
        return Err("the kernel connected for a load it refused".into());
    }
    let third = loaded(load(stream, parent, small_size, &open(&small)?)?)?;
    // The parent narrowed: they stay, and no more come.
    ok(&["policy", &parent.to_string(), "--cells", "0"])?;
    let got = ask(stream, 2, &Request::Resume(second), None)?;
    expect(got, "resume under a narrowed parent", "free budget")?;
    let got = load(stream, parent, small_size, &open(&small)?)?;
    expect(
        got,
        "a load under a narrowed parent",
        "room for 0 more cells",
    )?;
    let suspended = |out: &str, id: u32| {
        out.lines()
            .any(|l| l.starts_with(&format!("{id} ")) && l.contains("suspended"))
    };
    let out = ok(&["ps"])?;
    if !suspended(&out, second) || !suspended(&out, third) {
        return Err(format!(
            "{second} and {third} wait on under a narrowed parent: {out}"
        ));
    }
    drop(scope);
    // The parent's parent ends, and they end too.
    ok(&["kill", &place])?;
    let out = ok(&["ps"])?;
    for id in [second, third] {
        if !out
            .lines()
            .any(|l| l.starts_with(&format!("{id} ")) && l.contains("killed"))
        {
            return Err(format!("{id} ends with the parent it waits for: {out}"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let record = format!("Killed: loaded cell {third}");
    while !ok(&["audit", "tail", "--kind", "ended"])?.contains(&record) {
        if Instant::now() > deadline {
            return Err(format!("no `{record}` in the audit log"));
        }
        thread::sleep(Duration::from_millis(50));
    }

    let out = ok(&["ps"])?;
    if !suspended(&out, alone) {
        return Err(format!(
            "loaded cell {alone} ended though it waits for no parent: {out}"
        ));
    }
    ok(&["resume", &alone.to_string()])?;
    ok(&["kill", &alone.to_string()])?;

    // Load, start a child, load under the child: the room is the same.
    let top = run(&["--mem", "8M", "--cells", "4"])?;
    let place = top.to_string();
    let file = large.to_string_lossy();
    let limits = ["--mem", "1M", "--sockets", "0", "--cells", "0"];
    ok(&[&["load", &file, "--parent", &place][..], &limits].concat())?;
    let below = run(&["--parent", &place, "--mem", "7M", "--cells", "2"])?;
    let mut above = Scope::start(rhizo, state, top)?;
    let got = load(&mut above.connect()?, below, large_size, &open(&large)?)?;
    let why = format!("cell {top} may hold 8.0 MiB: ");
    expect(got, "a load under a child started since", &why)?;
    above = Scope::start(rhizo, state, below)?;
    let got = load(&mut above.connect()?, below, large_size, &open(&large)?)?;
    let why = "a cell above has no room for more";
    expect(got, "the same, scoped to the child", why)?;
    drop(above);
    ok(&["kill", &place])?;
    // One without limits may have no child: refused before the load.
    let free = run(&[])?;
    let scope = Scope::start(rhizo, state, free)?;
    let got = load(&mut scope.connect()?, free, small_size, &open(&small)?)?;
    expect(got, "a load under a cell without limits", "unlimited")?;
    drop(scope);
    ok(&["kill", &free.to_string()])?;
    let _ = std::fs::remove_file(&small);
    let _ = std::fs::remove_file(&large);
    Ok(())
}

/// Spec `control-plane`, "Rows of ended cells" (change
/// `bound-waiting-loads`): a cell of one domain prints and ends, then over
/// 1,100 end in another, the first of them promoted to roots before. The
/// table keeps its bound, the quiet domain's row and its output, and a
/// client watching one of the cells gets its end.
pub(super) fn ended_rows(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    const ROUNDS: usize = 11;
    const COPIES: usize = 100;
    const PROMOTED: usize = 10;
    let over = |l: &str| {
        ["exited", "killed", "faulted"]
            .iter()
            .any(|s| l.contains(s))
    };
    let row = |out: &str, id: &str| {
        let line = out
            .lines()
            .find(|l| l.split_whitespace().next() == Some(id));
        line.map(String::from)
    };
    let ends =
        || -> Result<usize> { Ok(ok(&["audit", "tail", "--kind", "ended"])?.lines().count()) };
    let run = |more: &[&str]| -> Result<String> {
        let words = ["run", "idle", "--detach", "--sockets", "0"];
        cell_in(&ok(&[&words[..], more].concat())?).map(|id| id.to_string())
    };
    let quiet = cell_in(&ok(&["run", "hello", "--detach"])?)?.to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !row(&ok(&["ps"])?, &quiet).is_some_and(|l| l.contains("exited 0")) {
        if Instant::now() > deadline {
            return Err("`hello` did not end".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let template = run(&[])?;
    ok(&["freeze", &template])?;
    let busy = run(&["--mem", "40M", "--cells", "120"])?;
    let copies = |n: usize, parent: &str, more: &[&str]| -> Result<Vec<String>> {
        let n = n.to_string();
        let words = [
            "fork",
            &template,
            &n,
            "--parent",
            parent,
            "--mem",
            "256K",
            "--sockets",
            "0",
            "--cells",
            "0",
        ];
        let out = ok(&[&words[..], more].concat())?;
        let ids = out.split(['[', ']']).nth(1).unwrap_or_default();
        Ok(ids.split(", ").map(String::from).collect())
    };
    let before = ends()?;
    let parent = run(&["--parent", &busy, "--mem", "4M", "--cells", "10"])?;
    let promoted = copies(PROMOTED, &parent, &["--on-parent-end", "promote"])?;
    ok(&["kill", &parent])?;
    for cell in &promoted {
        ok(&["kill", cell])?;
    }
    for round in 0..ROUNDS {
        let parent = run(&["--parent", &busy, "--mem", "30M", "--cells", "100"])?;
        let cells = copies(COPIES, &parent, &[])?;
        let watch = (round == 0)
            .then(|| {
                Command::new(rhizo)
                    .arg("--state")
                    .arg(state)
                    .args(["attach", &cells[0]])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| e.to_string())
            })
            .transpose()?;
        ok(&["kill", &parent])?;
        if let Some(watch) = watch {
            let out = watch.wait_with_output().map_err(|e| e.to_string())?;
            let said = [out.stdout, out.stderr].concat();
            let said = String::from_utf8_lossy(&said);
            if !said.contains("killed") {
                return Err(format!("the end of watched cell {}: {said}", cells[0]));
            }
        }
    }
    let ended = 1 + PROMOTED + ROUNDS * (COPIES + 1);
    let deadline = Instant::now() + Duration::from_secs(20);
    while ends()? < before + ended {
        if Instant::now() > deadline {
            return Err(format!("{} of {ended} ends audited", ends()? - before));
        }
        thread::sleep(Duration::from_millis(100));
    }
    let out = ok(&["ps"])?;
    let kept = out.lines().filter(|l| over(l)).count();
    if kept != 1024 {
        return Err(format!("{kept} rows of ended cells after {ended} ends"));
    }
    if let Some(cell) = promoted.iter().find(|c| row(&out, c).is_some()) {
        return Err(format!(
            "promoted cell {cell} counts for a domain of its own"
        ));
    }
    let left = ok(&["attach", &quiet])?;
    if !row(&out, &quiet).is_some_and(|l| l.contains("exited 0")) || !left.contains("hello") {
        return Err(format!(
            "cell {quiet} of a quiet domain lost its end or {left:?}"
        ));
    }
    for cell in [&busy, &template] {
        ok(&["kill", cell])?;
    }
    Ok(())
}
