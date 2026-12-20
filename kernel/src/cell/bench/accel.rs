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
