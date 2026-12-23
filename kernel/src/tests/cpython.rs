//! CPython.

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(stack_grows_on_touch_and_returns_its_frames),
    ktest_case!(cpython_in_a_cell),
    ktest_case!(a_cpython_agent_talks_forks_and_survives_suspend),
    ktest_case!(copies_draw_different_random),
    ktest_case!(faulthandler_reports_a_fault),
    ktest_case!(cpython_alarm_and_setitimer),
];

/// A program using 4 MiB of stack, and a system call writing into stack it
/// never touched, run as on Linux: the stack grows a page at a time up to
/// its 8 MiB limit, and every page comes back when the cell ends (design D5
/// of `add-cpython`).
fn stack_grows_on_touch_and_returns_its_frames() {
    assert_no_leak("libc_deep_stack");
}

/// CPython running `cells/python/agent_demo.py` with its standard library
/// in the cell's files prints what it prints on Linux; frozen after its
/// warm-up as a template, every cell forked from it answers without warming
/// up again. Built only when its source is given (`RHIZO_CPYTHON_SRC`, set
/// in CI); otherwise the test says it did not run.
fn cpython_in_a_cell() {
    let image = crate::cell::test_image("cpython");
    let Some(files) = crate::cell::cpython_files() else {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    };
    let argv = expected::CPYTHON_ARGV.map(str::as_bytes);
    let mut host = Host::new();
    let id = host
        .spawn_with_files(image, &argv, files.clone(), true, true)
        .expect("spawn");
    host.run(|_| false);
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), expected::CPYTHON_STDOUT.into())
    );
    let template = host
        .spawn_with_files(image, &argv, files, true, false)
        .expect("spawn");
    host.run_to_pause(template, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    let answer = expected::CPYTHON_STDOUT
        .strip_prefix("warm\n")
        .expect("warm first");
    let ids: Vec<u32> = (0..3)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("fork")
        })
        .collect();
    host.run(|_| false);
    for id in ids {
        assert_eq!(ended(&host, id), (Ending::Exit(0), answer.into()));
    }
}

/// The CPython agent end to end (change `add-agent-workload`): it talks to
/// the host's fake model over HTTP through the network card for a few
/// turns, suspended and lazily resumed after each one with its connection
/// kept, then forks into branches at its decision point. Its transcript is
/// the one a Linux process prints (`cells/expected.rs`, checked on Linux by
/// `xtask`), and nothing stays open once the host is gone.
fn a_cpython_agent_talks_forks_and_survives_suspend() {
    if crate::cell::cpython_files().is_none() {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    }
    if crate::wire::options().llm.is_none() {
        arch::console::BootConsole.write_bytes(b"(no network card and model server: not run) ");
        return;
    }
    let mut host = Host::new();
    let run = crate::cell::agent(
        &mut host,
        expected::AGENT_TURNS,
        Some(Resume::Lazy),
        b"fake",
        crate::cell::AgentOutput::Transcript,
    )
    .unwrap_or_else(|why| panic!("the agent did not finish: {why}"));
    assert_eq!(
        run.suspend_resume_ns.len(),
        expected::AGENT_TURNS,
        "suspended after every turn"
    );
    assert_eq!(
        alloc::string::String::from_utf8_lossy(&run.transcript),
        expected::AGENT_TRANSCRIPT
    );
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
    // The card's connections finish closing with the model server: the
    // kernel goes back to holding nothing for the agent.
    settle_wire();
}

/// Two copies of a CPython template frozen after its warm-up (`random`
/// imported and seeded), and two resumes of a snapshot of the template,
/// each print a `random.random()` and an `os.urandom(16)` of their own:
/// they reseed once they see their copy generation changed (spec
/// `cell-hierarchy`, design D22 of `add-cell-hierarchy`).
fn copies_draw_different_random() {
    let image = crate::cell::test_image("cpython");
    let Some(files) = crate::cell::cpython_files() else {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    };
    let mut argv: Vec<&[u8]> = expected::CPYTHON_ARGV.map(str::as_bytes).to_vec();
    argv.push(b"random");
    let mut host = Host::new();
    let template = host
        .spawn_with_files(image, &argv, files, true, false)
        .expect("spawn");
    host.run_to_pause(template, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(template));
    let mut ids: Vec<u32> = (0..2)
        .map(|_| {
            host.spawn_from_template(template, true, false)
                .expect("copy")
        })
        .collect();
    for _ in 0..2 {
        let snapshot = host.template_snapshot(template).unwrap_or_else(|| {
            let free = crate::memory::free_bytes() >> 20;
            panic!("snapshot of template {template}: no room ({free} MiB free)")
        });
        ids.push(
            host.resume(snapshot, Resume::Lazy, true, false)
                .expect("load"),
        );
    }
    host.run(|_| false);
    let answer = expected::CPYTHON_STDOUT
        .strip_prefix("warm\n")
        .expect("warm first");
    let draws: Vec<alloc::string::String> = ids
        .into_iter()
        .map(|id| {
            let (ending, out) = ended(&host, id);
            assert_eq!(ending, Ending::Exit(0), "{out}");
            let draw = out.strip_prefix(answer).expect("the answer first");
            assert_eq!(draw.split(' ').count(), 2, "{draw}");
            draw.into()
        })
        .collect();
    for (i, a) in draws.iter().enumerate() {
        for b in &draws[i + 1..] {
            for (x, y) in a.split(' ').zip(b.split(' ')) {
                assert_ne!(x, y, "two copies drew the same");
            }
        }
    }
}

/// CPython with `faulthandler` on reads address 0: its handler for
/// `SIGSEGV` prints the Python traceback on standard error, then raises
/// the signal again at its default action, and the cell ends by `SIGSEGV`
/// (spec `linux-abi`, scenario "faulthandler"; the cell's CPython has no
/// `ctypes`, so `faulthandler._read_null` reads address 0 instead of
/// `ctypes.string_at(0)`).
fn faulthandler_reports_a_fault() {
    let image = crate::cell::test_image("cpython");
    let Some(files) = crate::cell::cpython_files() else {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    };
    let argv: [&[u8]; 5] = [
        b"/usr/bin/python3",
        b"-X",
        b"faulthandler",
        b"-c",
        b"import faulthandler\nfaulthandler._read_null()",
    ];
    let mut host = Host::new();
    let id = host
        .spawn_with_files(image, &argv, files, true, false)
        .expect("spawn");
    host.run(|h| h.finished(id).is_some());
    let (ending, text) = ended(&host, id);
    assert_eq!(ending, Ending::Signal(11), "{text}");
    assert!(
        text.starts_with("Fatal Python error: Segmentation fault"),
        "{text}"
    );
    assert!(
        text.contains("File \"<string>\", line 2 in <module>"),
        "{text}"
    );
}

/// CPython's `signal.setitimer`, `signal.pause`, `signal.getitimer` and
/// `signal.alarm` (task 3.1 of `add-signals`), running
/// `cells/python/alarm_demo.py`: a 50 ms timer ends `pause` after its
/// handler, a 10 ms one re-arms while Python loops, and `alarm` returns
/// the seconds left, as on Linux.
fn cpython_alarm_and_setitimer() {
    let image = crate::cell::test_image("cpython");
    let Some(files) = crate::cell::cpython_files() else {
        arch::console::BootConsole.write_bytes(b"(CPython not built: not run) ");
        return;
    };
    let argv: [&[u8]; 2] = [b"/usr/bin/python3", b"/app/alarm_demo.py"];
    let mut host = Host::new();
    let id = host
        .spawn_with_files(image, &argv, files, true, false)
        .expect("spawn");
    host.run(|h| h.finished(id).is_some());
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), "[14]\n0.01\n0 5\n".into())
    );
}
