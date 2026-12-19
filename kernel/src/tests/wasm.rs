//! A WebAssembly tool run by `wasmi` in an ordinary cell (change
//! `add-wasm-cell`): its answers, and the module's state through forks,
//! templates, suspends and resumes.

use super::*;
use expected::{WASM_REQUEST, WASM_REQUEST_STDOUT, WASM_SESSION_STDOUT};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(wasm_tool_answers_as_on_linux),
    ktest_case!(wasm_tool_reads_its_request_from_standard_input),
    ktest_case!(wasm_session_survives_a_suspend_after_every_step),
    ktest_case!(wasm_session_diverges_in_forks_and_continues_in_copies),
];

/// What `wasm session` prints after its pause.
fn after_pause() -> &'static str {
    WASM_SESSION_STDOUT
        .strip_prefix("ready\n")
        .expect("the session pauses after `ready`")
}

/// The built-in request's answer, as on Linux, and every frame back.
fn wasm_tool_answers_as_on_linux() {
    assert_no_leak("wasm");
}

/// The tool reads the request the host writes into the cell's standard
/// input until its end, and answers it as on Linux.
fn wasm_tool_reads_its_request_from_standard_input() {
    let mut host = Host::new();
    let mut files = rhizo_fs::Fs::new();
    files.host_input().expect("standard input");
    let id = host
        .spawn_with_files(
            crate::cell::test_image("wasm"),
            &[b"wasm"],
            files,
            true,
            false,
        )
        .expect("spawn wasm");
    assert!(matches!(
        host.input(id, Some(WASM_REQUEST.as_bytes())),
        Some(Ok(()))
    ));
    assert!(matches!(host.input(id, None), Some(Ok(()))));
    host.run(|h| h.finished(id).is_some());
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), WASM_REQUEST_STDOUT.into())
    );
}

/// Suspended after every scheduling step, its snapshot exported to bytes
/// and loaded, the module's state (its globals, its memory and the
/// interpreter's stack in the middle of a call) continues: the whole output
/// is Linux's.
fn wasm_session_survives_a_suspend_after_every_step() {
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let mut id = spawn(&mut host, "wasm", &[b"session"]);
        let mut output = Vec::new();
        let mut resumes = 0;
        loop {
            host.step();
            if let Some(done) = host.finished(id) {
                output.extend_from_slice(&done.output);
                let text = alloc::string::String::from_utf8_lossy(&output);
                assert_eq!(done.ending, Ending::Exit(0), "{mode:?}: {text}");
                break;
            }
            let snapshot = host.suspend(id).expect("live");
            output.extend_from_slice(&host.finished(id).expect("suspended").output);
            let crc = crate::arch::mem::crc32c;
            let bytes = snapshot.export(&DirectMap, crc);
            let snapshot =
                Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
            id = host.resume(snapshot, mode, true, false).expect("resume");
            resumes += 1;
        }
        assert!(resumes >= 4, "suspended {resumes} times: at each yield");
        assert_eq!(
            alloc::string::String::from_utf8_lossy(&output),
            WASM_SESSION_STDOUT,
            "{mode:?}"
        );
    }
}

/// Paused after `ready`, the session is forked, frozen as a template and
/// copied, suspended and resumed eagerly and lazily: every copy continues
/// the module's state to the same digest, then writes its own id into the
/// module and finds only its own there after its siblings wrote theirs.
/// Every frame comes back.
fn wasm_session_diverges_in_forks_and_continues_in_copies() {
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "wasm", &[b"session"]);
        host.run_to_pause(id, b"ready", Pause::Slice)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    }
    let before = memory_balance();
    let mut host = Host::new();
    let first = ready(&mut host);
    let mut copies = host.fork(first, 2).expect("fork");
    let template = ready(&mut host);
    assert!(host.freeze(template));
    for _ in 0..2 {
        copies.push(
            host.spawn_from_template(template, true, false)
                .expect("copy"),
        );
    }
    for mode in [Resume::Eager, Resume::Lazy] {
        let id = ready(&mut host);
        let snapshot = host.suspend(id).expect("live");
        copies.push(host.resume(snapshot, mode, true, false).expect("resume"));
    }
    host.run(|_| false);
    assert_eq!(
        ended(&host, first),
        (Ending::Exit(0), WASM_SESSION_STDOUT.into())
    );
    for id in copies {
        assert_eq!(ended(&host, id), (Ending::Exit(0), after_pause().into()));
    }
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}
