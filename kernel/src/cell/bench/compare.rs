//! `bench=compare mib=N` (change `add-vm-comparison`): the comparison's
//! agent (`agent_state`, N MiB of state) taken through the operations
//! `cargo xtask compare` also takes a Firecracker microVM through. One
//! `rhizo-compare` line per operation, with every sample; the host reads
//! the VM's memory at each `rhizo-mark compare-fork-N` (design D10).
//! With `agent=python`, the agent is `cells/python/agent_state.py` in
//! CPython (design D18).

use super::*;
use alloc::string::String;

/// Samples of each timed operation per boot.
const SAMPLES: usize = 7;
/// Copies of one template, in rising order (design D10).
const COPIES: [usize; 3] = [1, 10, 100];
/// How long the VM holds still after a mark, for the host to read it.
const MARK_WINDOW_NS: u64 = 200_000_000;

/// Runs the comparison with the agent's state from `mib=` (16 MiB without).
pub fn compare_with_vms(console: &mut impl Console) {
    use core::fmt::Write;
    let options = crate::wire::options();
    let mib = options.mib.unwrap_or(16);
    let mut out = rhizo_hal::ConsoleWriter(console);
    let size = alloc::format!("{mib}");
    let ready = alloc::format!("agent-ready {mib}");
    let mut host = Host::new();
    let python = options.python;
    let (c, py): ([&[u8]; 2], [&[u8]; 3]) = (
        [b"agent_state", size.as_bytes()],
        [b"/usr/bin/python3", b"/app/agent_state.py", size.as_bytes()],
    );
    let argv: &[&[u8]] = if python { &py } else { &c };
    let agent = |host: &mut Host, argv: &[&[u8]], ready: &str| started(host, python, argv, ready);
    let ns = |t0: u64| bench_ns(bench_clock() - t0).unwrap_or(0);

    // Copies first: the VM's resident memory at each mark is then the
    // high-water mark of the template and N copies (design D10).
    let template = agent(&mut host, argv, &ready);
    let digest = answer(&mut host, template);
    assert!(host.freeze(template));
    let free = memory::free_bytes();
    mark(&mut out, "compare-template");
    for n in COPIES {
        let t0 = bench_clock();
        let copies: Vec<u32> = (0..n)
            .map(|_| {
                let id = host
                    .spawn_from_template(template, true, false)
                    .expect("a copy");
                check(&answer(&mut host, id), &digest);
                id
            })
            .collect();
        let fork_ns = ns(t0);
        let per_cell = (free - memory::free_bytes()) / n as u64;
        mark(&mut out, &alloc::format!("compare-fork-{n}"));
        let _ = writeln!(
            out,
            "rhizo-compare op=fork n={n} ns={fork_ns} cell_bytes={per_cell}"
        );
        for id in copies {
            assert!(host.kill(id));
        }
        host.run(|_| false);
        host.finished.clear();
    }
    assert!(host.drop_template(template));

    let mut cold = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let t0 = bench_clock();
        let id = agent(&mut host, argv, &ready);
        check(&answer(&mut host, id), &digest);
        cold.push(ns(t0));
        assert!(host.kill(id));
        host.run(|_| false);
        host.finished.clear();
    }
    print(&mut out, "cold", &cold);

    let mut id = agent(&mut host, argv, &ready);
    let mut request = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let t0 = bench_clock();
        check(&answer(&mut host, id), &digest);
        request.push(ns(t0));
    }
    print(&mut out, "request", &request);

    let (mut suspend, mut resume, mut bytes) = (Vec::new(), Vec::new(), 0);
    for _ in 0..SAMPLES {
        let t0 = bench_clock();
        let snapshot = host.suspend(id).expect("suspend");
        suspend.push(ns(t0));
        bytes = snapshot.held_bytes();
        let t0 = bench_clock();
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        check(&answer(&mut host, id), &digest);
        resume.push(ns(t0));
    }
    print(&mut out, "suspend", &suspend);
    print(&mut out, "resume", &resume);
    let _ = writeln!(
        out,
        "rhizo-compare op=snapshot bytes={bytes} digest={digest}"
    );

    // As Firecracker's diff snapshot is taken (design D4 of
    // `incremental-suspend`): suspend, resume, one request, then the
    // second suspend timed; its size is its heap bytes.
    let (mut diff, mut diff_bytes) = (Vec::with_capacity(SAMPLES), 0);
    for _ in 0..SAMPLES {
        let snapshot = host.suspend(id).expect("suspend");
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        check(&answer(&mut host, id), &digest);
        let t0 = bench_clock();
        let snapshot = host.suspend(id).expect("suspend");
        diff.push(ns(t0));
        diff_bytes = snapshot.heap_bytes();
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
    }
    print(&mut out, "suspend_diff", &diff);
    let _ = writeln!(out, "rhizo-compare op=diff bytes={diff_bytes}");

    // A diff saved as a file (task 4.2 of `diff-save`): a tracked save,
    // then rounds of a resume, one request, a suspend and a save as a
    // diff of the save before, as `cell.save_diff_us` takes it; the
    // diff's time and its file's bytes.
    let crc = crate::arch::mem::crc32c;
    let mut snapshot = host.suspend(id).expect("suspend");
    drop(snapshot.export_tracked(&DirectMap, crc, Some(1), None));
    let (mut save, mut save_bytes) = (Vec::with_capacity(SAMPLES), 0);
    for round in 1..=SAMPLES as u64 {
        id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        check(&answer(&mut host, id), &digest);
        snapshot = host.suspend(id).expect("suspend");
        let t0 = bench_clock();
        let file = snapshot.export_tracked(&DirectMap, crc, Some(round + 1), Some(round));
        save.push(ns(t0));
        save_bytes = file.len();
    }
    id = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    print(&mut out, "save_diff", &save);
    let _ = writeln!(out, "rhizo-compare op=save_diff_file bytes={save_bytes}");
    assert!(host.kill(id));
    host.run(|_| false);
}

/// A new agent with host input, run until it is ready and waits.
pub(super) fn agent(host: &mut Host, argv: &[&[u8]], ready: &str) -> u32 {
    started(host, false, argv, ready)
}

/// [`agent`], in CPython with its files if `python` (design D18).
fn started(host: &mut Host, python: bool, argv: &[&[u8]], ready: &str) -> u32 {
    let (image, mut files) = match python {
        true => (
            test_image("cpython"),
            cpython_files().expect("CPython built (RHIZO_CPYTHON_SRC)"),
        ),
        false => (test_image("agent_state"), no_files()),
    };
    files.host_input().expect("host input");
    let id = host
        .spawn_with_files(image, argv, files, true, false)
        .expect("spawn the agent");
    host.run_to_pause(id, ready.as_bytes(), Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    id
}

/// Sends live agent `id` one request and runs until it answers; returns
/// the digest it answered.
pub(super) fn answer(host: &mut Host, id: u32) -> String {
    let from = host.output(id).map_or(0, <[u8]>::len);
    assert!(matches!(host.input(id, Some(b"go\n")), Some(Ok(()))));
    let answered = |out: &[u8]| out.len() > from && out.ends_with(b"\n");
    host.run(|h| h.finished(id).is_some() || h.output(id).is_some_and(answered));
    let out = host
        .output(id)
        .unwrap_or_else(|| panic!("agent {id} ended"));
    let line = String::from_utf8_lossy(&out[from..]);
    let digest = line.trim_end().rsplit(' ').next().unwrap_or_default();
    assert!(line.starts_with("agent-answer "), "agent {id}: {line}");
    digest.into()
}

/// Every answer is the same digest: the agent has all of its state.
fn check(digest: &str, expected: &str) {
    assert_eq!(digest, expected, "the agent's state changed");
}

/// A mark for the host, then [`MARK_WINDOW_NS`] holding still.
pub(super) fn mark(out: &mut impl core::fmt::Write, name: &str) {
    let _ = writeln!(out, "rhizo-mark {name}");
    let end = timer::cycles_to_ns(Counter.cycles()).unwrap_or(0) + MARK_WINDOW_NS;
    while timer::cycles_to_ns(Counter.cycles()).unwrap_or(u64::MAX) < end {
        core::hint::spin_loop();
    }
}

/// One operation's samples, in nanoseconds.
fn print(out: &mut impl core::fmt::Write, op: &str, samples: &[u64]) {
    let _ = write!(out, "rhizo-compare op={op} ns=");
    for (i, s) in samples.iter().enumerate() {
        let _ = write!(out, "{}{s}", if i == 0 { "" } else { "," });
    }
    let _ = writeln!(out);
}
