//! `bench-cell`: a cell's model sessions through its accelerator handle
//! (task 1.6 of `add-accelerators`, design D13), against the fake broker
//! `xtask` starts (`accel=`).

use super::*;
use rhizo_cap::{AccelBudget, AccelTerms, Rights};

/// `(session_open_ns, token_rtt_ns)` as the `accel bench` cell times them
/// (see `cells/src/bin/accel.rs`): opening a session and its first empty
/// turn, and one turn of one token in and one out, each through
/// `/run/rhizo/accel/<label>`, the kernel and its connection to the
/// broker through the network card. Why not, where there is no broker.
pub(super) fn accel_figures() -> Result<(u64, u64), alloc::string::String> {
    crate::wire::options()
        .accel
        .ok_or("no accelerator broker on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let budget = AccelBudget {
        mem: 1 << 20,
        kv_host: 0,
        time: 0,
        sessions: 2,
    };
    host.register_accel(1, &[FAKE_MODEL], budget)
        .map_err(|e| alloc::format!("register the fake: {e:?}"))?;
    let id = host
        .spawn(
            test_image("accel"),
            &[b"accel", b"bench", b"m"],
            true,
            false,
        )
        .expect("spawn");
    let terms = AccelTerms { models: 1, budget };
    if let Err(e) = host.grant_accel(id, 1, Rights::INFER, terms, b"m") {
        host.kill(id);
        host.run(|_| false);
        return Err(alloc::format!("a handle: {e:?}"));
    }
    // A broker that never answers must not stop the benchmarks.
    let end = now_ns().saturating_add(30_000_000_000);
    host.run_until(end, |h| h.finished(id).is_some());
    let out = match host.finished(id) {
        Some(f) if f.ending == Ending::Exit(0) => {
            alloc::string::String::from_utf8_lossy(&f.output).into_owned()
        }
        Some(f) => {
            let out = alloc::string::String::from_utf8_lossy(&f.output).into_owned();
            return Err(alloc::format!("the cell failed: {}", out.trim()));
        }
        None => {
            let out = alloc::string::String::from_utf8_lossy(host.output(id).unwrap_or_default())
                .trim()
                .replace('\n', " | ");
            host.kill(id);
            host.run(|_| false);
            return Err(alloc::format!("no answer from the broker in 30 s: {out}"));
        }
    };
    let field = |key: &str| -> Option<u64> {
        out.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))?
            .parse()
            .ok()
    };
    match (field("open_ns"), field("token_ns")) {
        (Some(open), Some(token)) => Ok((open, token)),
        _ => Err(alloc::format!("the cell printed {}", out.trim())),
    }
}

pub(super) fn rounds(console: &mut impl Console) -> Result<(), alloc::string::String> {
    crate::wire::options()
        .accel
        .ok_or("no accelerator broker on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let budget = AccelBudget {
        mem: 1 << 20,
        kv_host: 0,
        time: 0,
        sessions: 2,
    };
    host.register_accel(1, &[FAKE_MODEL], budget)
        .map_err(|e| alloc::format!("register the fake: {e:?}"))?;
    let id = host
        .spawn(
            test_image("accel"),
            &[b"accel", b"rounds", b"m"],
            true,
            false,
        )
        .expect("spawn");
    let terms = AccelTerms { models: 1, budget };
    if let Err(e) = host.grant_accel(id, 1, Rights::INFER, terms, b"m") {
        host.kill(id);
        host.run(|_| false);
        return Err(alloc::format!("a handle: {e:?}"));
    }
    // A broker that never answers must not stop the benchmarks.
    let end = now_ns().saturating_add(100_000_000_000);
    host.run_until(end, |h| h.finished(id).is_some());
    use crate::cell::accel::round::*;
    use core::fmt::Write;
    let mut to = rhizo_hal::ConsoleWriter(console);
    for (m, _) in SUM.iter().enumerate() {
        let get = |a: &[core::sync::atomic::AtomicU32]| -> Vec<u32> {
            a.iter().map(|n| n.load(Ordering::Relaxed)).collect()
        };
        let took = get(&TOOK[m]);
        let n = u64::from(took.iter().sum::<u32>()).max(1);
        let _ = writeln!(
            to,
            "WORK round {m}: n {n} mean {} looks {}\nWORK took {m}: {took:?}\nWORK seen {m}: {:?}\nWORK after {m}: {:?}",
            SUM[m].load(Ordering::Relaxed) / n,
            LOOP[m].load(Ordering::Relaxed) * 1000 / n,
            get(&SEEN[m]),
            get(&AFTER[m])
        );
    }
    let ended = host.finished(id).map(|f| f.ending);
    let _ = writeln!(to, "WORK end {ended:?}");
    Ok(())
}

/// Copies `api_cache_writes` forks its source into.
const API_FORKS: usize = 10;

/// `accel.api_cache_writes` (task 3.3 of `add-accelerators`, design D13):
/// the provider cache writes the fake API server behind `xtask`'s broker
/// records for an `accel hosted` cell, holding a long prompt on the hosted
/// model, forked into [`API_FORKS`] copies that each send a turn (1 when
/// the shared prefix is written once, at the fork point), as the in-kernel
/// `ten_forks_one_cache_write` runs it. Why not, where there is no broker.
pub(super) fn api_cache_writes() -> Result<u64, alloc::string::String> {
    use alloc::string::String;
    crate::wire::options()
        .accel
        .ok_or("no accelerator broker on this VMM")?;
    let (model, (ip, port)) = hosted_model().ok_or("no hosted model on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let budget = AccelBudget {
        mem: 1 << 20,
        kv_host: 0,
        time: 0,
        sessions: 1 + API_FORKS as u32,
    };
    host.register_accel(1, &[FAKE_MODEL, model], budget)
        .map_err(|e| alloc::format!("register the broker's models: {e:?}"))?;
    let mut files = no_files();
    files.host_input().map_err(|e| alloc::format!("{e:?}"))?;
    let source = host
        .spawn_with_files(
            test_image("accel"),
            &[b"accel", b"hosted", b"m"],
            files,
            true,
            false,
        )
        .expect("spawn");
    // The hosted model is the second.
    let terms = AccelTerms {
        models: 0b10,
        budget,
    };
    let mut cells = alloc::vec![source];
    let result = (|| {
        host.grant_accel(source, 1, Rights::INFER, terms, b"m")
            .map_err(|e| alloc::format!("a handle: {e:?}"))?;
        // A broker that never answers must not stop the benchmarks.
        let end = now_ns().saturating_add(30_000_000_000);
        host.run_until(end, |h| {
            h.finished(source).is_some() || h.output(source).is_some_and(|o| o.ends_with(b"\n"))
        });
        let ready = String::from_utf8_lossy(host.output(source).unwrap_or_default());
        let nonce: String = ready
            .strip_prefix("ready ")
            .and_then(|n| n.strip_suffix('\n'))
            .ok_or_else(|| alloc::format!("the cell printed {:?}", ready.trim()))?
            .into();
        let copies = host.fork(source, API_FORKS).ok_or("fork")?;
        cells.extend_from_slice(&copies);
        for &id in &copies {
            let _ = host.input(id, Some(b"go\n"));
        }
        host.run_until(end, |h| copies.iter().all(|&id| h.finished(id).is_some()));
        for &id in &copies {
            match host.finished(id) {
                Some(f) if f.ending == Ending::Exit(0) => {}
                Some(f) => {
                    let out = String::from_utf8_lossy(&f.output);
                    return Err(alloc::format!("a copy failed: {}", out.trim()));
                }
                None => return Err("no answer from the broker in 30 s".into()),
            }
        }
        let request = alloc::format!("GET /counts?containing={nonce} HTTP/1.1\r\n\r\n");
        let reply = host
            .exchange(ip, port, request.as_bytes())
            .map_err(|e| alloc::format!("the fake API's counts: {e:?}"))?;
        let reply = String::from_utf8_lossy(&reply);
        // `writes=W reads=R keys=K`
        reply
            .split("\r\n\r\n")
            .nth(1)
            .and_then(|counts| counts.strip_prefix("writes="))
            .and_then(|rest| rest.split(' ').next())
            .and_then(|w| w.parse().ok())
            .ok_or_else(|| alloc::format!("the fake API said {:?}", reply.trim()))
    })();
    for id in cells {
        host.kill(id);
    }
    host.run(|_| false);
    result
}

/// What [`accel_sessions`] measures of one session of 8,192 tokens on the
/// fake (task 2.6 of `add-accelerators`, design D13).
pub(super) struct SessionFigures {
    /// Forking its cell into one copy, until the broker made the copy's
    /// session.
    pub fork_ns: u64,
    /// Tokens the broker computed again to put it back once its cell was
    /// loaded from bytes: 0 when its KV was imported.
    pub prefilled: u64,
    /// Resuming its cell loaded from bytes, its handle bound, until the
    /// broker took the KV the snapshot kept.
    pub restore_ns: u64,
    /// The bytes of that KV.
    pub kv_bytes: u64,
}

/// An `accel long` cell (a session whose context is 8,192 tokens) on the
/// fake broker `xtask` starts: forked into one copy, then suspended,
/// exported, loaded from its bytes with its handle bound and resumed, as
/// `rhizo load --bind-accel` does after `rhizo down` and `rhizo up`, and
/// run to its end. Why not, where there is no broker.
pub(super) fn accel_sessions() -> Result<SessionFigures, alloc::string::String> {
    use alloc::format;
    crate::wire::options()
        .accel
        .ok_or("no accelerator broker on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 64 << 20,
        time: 0,
        sessions: 4,
    };
    host.register_accel(1, &[FAKE_MODEL], budget)
        .map_err(|e| format!("register the fake: {e:?}"))?;
    let terms = AccelTerms { models: 1, budget };
    let mut files = no_files();
    files.host_input().map_err(|e| format!("{e:?}"))?;
    let argv: [&[u8]; 3] = [b"accel", b"long", b"m"];
    let id = host
        .spawn_with_files(test_image("accel"), &argv, files, true, false)
        .expect("spawn");
    let mut cells = alloc::vec![id];
    let result = (|| {
        host.grant_accel(id, 1, Rights::INFER, terms, b"m")
            .map_err(|e| format!("a handle: {e:?}"))?;
        // A broker that never answers must not stop the benchmarks.
        let end = now_ns().saturating_add(30_000_000_000);
        let late = |h: &mut Host| format!("no answer from the broker in 30 s: {:?}", h.output(id));
        host.run_until(end, |h| h.output(id) == Some(b"ready\n"));
        if host.output(id) != Some(b"ready\n") {
            return Err(late(&mut host));
        }
        let start = now_ns();
        let copies = host.fork(id, 1).ok_or("fork")?;
        cells.extend_from_slice(&copies);
        host.run_until(end, |_| Host::accel_settled());
        let fork_ns = now_ns() - start;
        let snapshot = host.suspend(id).ok_or("suspend")?;
        let kv_bytes = snapshot
            .handles()
            .sessions
            .iter()
            .map(|s| s.kv.len() as u64 * FRAME_SIZE)
            .sum();
        let crc = crate::arch::mem::crc32c;
        let bytes = snapshot.export(&crate::memory::DirectMap, crc);
        super::super::close_parked(&snapshot);
        host.drop_snapshot(&snapshot);
        drop(snapshot);
        let loaded = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc)
            .map_err(|e| format!("its bytes: {e:?}"))?;
        let binds = [super::super::accel::AccelBind {
            label: b"m".to_vec(),
            accel: 1,
            rights: Rights::INFER,
            terms,
        }];
        let prefilled = Host::accel_reprefilled();
        let start = now_ns();
        let mut bound = super::super::Binds {
            accels: &binds,
            ..Default::default()
        };
        let id = host
            .resume_bound(loaded, Resume::Lazy, true, false, &mut bound)
            .map_err(|_| "the loaded cell does not fit")?;
        cells.push(id);
        if let Some(e) = bound.accel_refused {
            return Err(format!("its handle: {e:?}"));
        }
        host.run_until(end, |_| Host::accel_settled());
        let restore_ns = now_ns() - start;
        let _ = host.input(id, Some(b"go\n"));
        host.run_until(end, |h| h.finished(id).is_some());
        match host.finished(id) {
            Some(f) if f.ending == Ending::Exit(0) => {}
            Some(f) => {
                let out = alloc::string::String::from_utf8_lossy(&f.output).into_owned();
                return Err(format!("the loaded cell failed: {}", out.trim()));
            }
            None => return Err(late(&mut host)),
        }
        Ok(SessionFigures {
            fork_ns,
            prefilled: Host::accel_reprefilled() - prefilled,
            restore_ns,
            kv_bytes,
        })
    })();
    for id in cells {
        host.kill(id);
    }
    host.run(|_| false);
    result
}

/// Copies `kv_shared` holds of one session.
const KV_COPIES: usize = 10;

/// `accel.kv_shared_bytes` (task 2.3 of `add-accelerators`, design D7 and
/// D13): an `accel long` cell (a session of 8,192 tokens) on the fake,
/// forked into [`KV_COPIES`] cells of its domain in all, each suspended.
/// The bytes of the KV frames their snapshots hold, each frame counted
/// once, and the bytes the same snapshots would hold unshared. Why not,
/// where there is no broker.
pub(super) fn kv_shared() -> Result<(u64, u64), alloc::string::String> {
    use alloc::format;
    crate::wire::options()
        .accel
        .ok_or("no accelerator broker on this VMM")?;
    let mut host = Host::new();
    host.wire_address(10_000_000_000)
        .ok_or("the network card got no address")?;
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 64 << 20,
        time: 0,
        sessions: KV_COPIES as u32,
    };
    host.register_accel(1, &[FAKE_MODEL], budget)
        .map_err(|e| format!("register the fake: {e:?}"))?;
    let terms = AccelTerms { models: 1, budget };
    let mut files = no_files();
    files.host_input().map_err(|e| format!("{e:?}"))?;
    let argv: [&[u8]; 3] = [b"accel", b"long", b"m"];
    let id = host
        .spawn_with_files(test_image("accel"), &argv, files, true, false)
        .expect("spawn");
    let mut cells = alloc::vec![id];
    let mut snapshots = Vec::new();
    let result = (|| {
        host.grant_accel(id, 1, Rights::INFER, terms, b"m")
            .map_err(|e| format!("a handle: {e:?}"))?;
        // A broker that never answers must not stop the benchmarks.
        let end = now_ns().saturating_add(30_000_000_000);
        host.run_until(end, |h| h.output(id) == Some(b"ready\n"));
        if host.output(id) != Some(b"ready\n") {
            return Err(format!(
                "no answer from the broker in 30 s: {:?}",
                host.output(id)
            ));
        }
        let copies = host.fork(id, KV_COPIES - 1).ok_or("fork")?;
        cells.extend_from_slice(&copies);
        host.run_until(end, |_| Host::accel_settled());
        for &c in &cells {
            snapshots.push(host.suspend(c).ok_or("suspend")?);
        }
        let mut frames = Vec::new();
        let mut copies_bytes = 0;
        for snapshot in &snapshots {
            for i in 0..snapshot.pages() {
                let page = snapshot.page(i);
                if !(rhizo_cell::KV_BASE..rhizo_cell::KV_END).contains(&page.virt) {
                    continue;
                }
                copies_bytes += page.size.bytes();
                match page.data {
                    Data::Frame(phys) => frames.push(phys),
                    // A page held as bytes is its snapshot's alone.
                    Data::Bytes(_) => frames.push(u64::MAX - copies_bytes),
                }
            }
        }
        frames.sort_unstable();
        frames.dedup();
        Ok((frames.len() as u64 * FRAME_SIZE, copies_bytes))
    })();
    for snapshot in snapshots {
        super::super::close_parked(&snapshot);
        host.drop_snapshot(&snapshot);
    }
    for id in cells {
        host.kill(id);
    }
    host.run(|_| false);
    result
}
