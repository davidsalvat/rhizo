//! Probe: how many scoped requests on their way a burst needs, and what an
//! operator's `kill` waits behind them.

use super::*;

const COPIES: u32 = 1000;

fn text(e: stdio::Error) -> String {
    e.to_string()
}

fn cell(m: Message) -> Result<u32> {
    match m {
        Message::Done {
            body: Body::Cell(c),
            ..
        } => Ok(c),
        o => {
            let why = match &o {
                Message::Failed { message, .. } => String::from_utf8_lossy(message).into_owned(),
                _ => format!("{o:?}"),
            };
            Err(format!("no cell: {why}"))
        }
    }
}

/// Sends `total` of `request(i)`, `k` on their way at most; what each got.
fn burst(
    c: &mut UnixStream,
    k: u32,
    total: u32,
    request: &dyn Fn(u32) -> Request,
) -> Result<(f64, Vec<Message>)> {
    let (mut decoder, mut buf) = (Decoder::any_version(), [0; 4096]);
    let mut got = Vec::new();
    let t0 = Instant::now();
    let mut sent = 0;
    while sent < k {
        sent += 1;
        c.write_all(&request(sent).encode(sent)).map_err(text)?;
    }
    while got.len() < total as usize {
        let n = c.read(&mut buf).map_err(text)?;
        if n == 0 {
            return Err("closed".into());
        }
        for &b in &buf[..n] {
            if let Some(Item::Frame(f)) = decoder.push(b) {
                got.push(Message::decode(&f).map_err(|e| format!("{e:?}"))?);
                if sent < total {
                    sent += 1;
                    c.write_all(&request(sent).encode(sent)).map_err(text)?;
                }
            }
        }
    }
    Ok((t0.elapsed().as_secs_f64() * 1e3, got))
}

pub(super) fn probe(rhizo: &Path, state: &Path, vmm: Vmm) -> Result {
    let vmm = vmm.id();
    let main = || UnixStream::connect(socket_in(state)).map_err(text);
    let mut operator = main()?;
    let mut call = |request: &Request| -> Result<(f64, Message)> {
        let t0 = Instant::now();
        operator.write_all(&request.encode(1)).map_err(text)?;
        let m = read_reply(&mut operator, 1)?;
        Ok((t0.elapsed().as_secs_f64() * 1e3, m))
    };
    let run = |words: &[&str], parent, memory: u64, cells| {
        Request::Run(Run {
            image: words[0].into(),
            argv: words.iter().map(|w| Vec::from(*w)).collect(),
            placement: Placement {
                parent,
                limits: rhizo_control::Limits {
                    memory,
                    cpu_ns: u64::MAX,
                    sockets: 0,
                    cells,
                },
                ..Placement::root()
            },
            ..Run::default()
        })
    };
    let root =
        cell(call(&run(&["idle"], 0, 2300 << 20, 20_000))?.1).map_err(|e| format!("root {e}"))?;
    let small = cell(call(&run(&["idle"], root, 1 << 20, 0))?.1)?;
    let mut parents = Vec::new();
    for _ in 0..16 {
        let p = cell(call(&run(&["idle"], root, 134 << 20, 1010))?.1)?;
        let c =
            cell(call(&run(&["idle"], p, 128 << 10, 0))?.1).map_err(|e| format!("source {e}"))?;
        parents.push((p, c));
    }
    let scope = Scope::start(rhizo, state, root)?;
    let connect = || -> Result<UnixStream> {
        let c = scope.connect()?;
        c.set_read_timeout(Some(Duration::from_secs(60)))
            .map_err(text)?;
        Ok(c)
    };
    let mut c = connect()?;
    let fork = |i: u32| {
        let (p, c) = parents[(i as usize - 1) % 16];
        Request::Fork {
            cell: c,
            n: COPIES,
            watch: false,
            placement: Placement {
                parent: p,
                ..Placement::root()
            },
        }
    };
    let one = |_| Request::Fork {
        cell: small,
        n: 1,
        watch: false,
        placement: Placement::root(),
    };
    let list = |_| Request::List;
    for beside in [false, true] {
        let spin = match beside {
            true => {
                let r = Request::Run(Run {
                    image: "spin".into(),
                    argv: ["spin", "ms", "3600000"].map(Vec::from).to_vec(),
                    ..Run::default()
                });
                Some(cell(call(&r)?.1)?)
            }
            false => None,
        };
        for round in 0..8 {
            for what in ["list", "fork"] {
                for k in [1u32, 2, 4, 8, 16, 32, 64] {
                    let request: &dyn Fn(u32) -> Request =
                        if what == "list" { &list } else { &one };
                    let (ms, got) = burst(&mut c, k, 64, request)?;
                    let (mut ns, mut new) = (0, Vec::new());
                    for m in got {
                        match m {
                            Message::Done { ns: n, body } => {
                                ns += n;
                                if let Body::Cells(ids) = body {
                                    new.extend(ids);
                                }
                            }
                            o => return Err(format!("{what}: {o:?}")),
                        }
                    }
                    println!(
                        "PROBE-BURST {vmm} {what} beside {beside} k {k} round {round}: {ms:.2} ms, {:.1} us each in the kernel",
                        ns as f64 / 64e3
                    );
                    for id in new {
                        call(&Request::Kill(id))?;
                    }
                }
            }
            // An operator's kill behind `k` requests always on their way.
            for what in ["list", "fork"] {
                for k in [0u32, 8, 16, 32, 64] {
                    let victim = cell(call(&run(&["idle"], 0, 1 << 20, 0))?.1)?;
                    let mut busy = connect()?;
                    let request: &(dyn Fn(u32) -> Request + Sync) =
                        if what == "list" { &list } else { &one };
                    let ms = thread::scope(|s| -> Result<f64> {
                        let asking = s.spawn(move || match k {
                            0 => Ok((0.0, Vec::new())),
                            _ => burst(&mut busy, k, k, request),
                        });
                        thread::sleep(Duration::from_micros(200));
                        let ms = call(&Request::Kill(victim))?.0;
                        let got = asking.join().map_err(|_| "panicked")??.1;
                        for m in got {
                            if let Message::Done {
                                body: Body::Cells(ids),
                                ..
                            } = m
                            {
                                for id in ids {
                                    call(&Request::Kill(id))?;
                                }
                            }
                        }
                        Ok(ms)
                    })?;
                    println!(
                        "PROBE-KILL {vmm} behind {what} beside {beside} k {k} round {round}: {ms:.2} ms"
                    );
                }
            }
            for k in [1u32, 4, 8, 16] {
                let victim = cell(call(&run(&["idle"], 0, 1 << 20, 0))?.1)?;
                let mut busy = connect()?;
                let fork = &fork;
                let (ms, forked) = thread::scope(|s| -> Result<_> {
                    let asking = s.spawn(move || burst(&mut busy, k, k, fork));
                    thread::sleep(Duration::from_micros(500));
                    let ms = call(&Request::Kill(victim))?.0;
                    Ok((ms, asking.join().map_err(|_| "panicked")??))
                })?;
                let (mut ns, mut refused, mut new) = (0, 0, Vec::new());
                for m in forked.1 {
                    match m {
                        Message::Done { ns: n, body } => {
                            ns += n;
                            if let Body::Cells(ids) = body {
                                new.extend(ids);
                            }
                        }
                        o => {
                            if refused == 0 {
                                println!("PROBE refused: {o:?}");
                            }
                            refused += 1;
                        }
                    }
                }
                println!(
                    "PROBE-MANY {vmm} beside {beside} k {k} round {round}: kill {ms:.2} ms; all forks {:.2} ms, {:.2} ms each in the kernel, {} copies, {refused} refused",
                    forked.0,
                    ns as f64 / 1e6 / f64::from(k),
                    new.len()
                );
                for id in new {
                    call(&Request::Kill(id))?;
                }
            }
        }
        if let Some(spin) = spin {
            call(&Request::Kill(spin))?;
        }
    }
    Ok(())
}
