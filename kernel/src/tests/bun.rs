//! Bun, alone in the kernel built with Bun embedded (change
//! `add-bun-workload`), whose VM has the memory it needs.

use super::javascript::{self, Demo};
use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(console_output_works),
    ktest_case!(compiled_answers_as_on_linux),
    ktest_case!(a_compiled_cell_suspends_resumes_and_forks),
    ktest_case!(compiled_copies_draw_different_random),
    ktest_case!(only_the_jit_has_memory_to_write_and_run),
    ktest_case!(bun_answers_as_on_linux),
    ktest_case!(bun_serves_a_request),
];

/// `cells/node/demo.js` compiled ahead of time.
const COMPILED: Demo = Demo {
    name: "the program compiled by Bun",
    files: crate::cell::bun_files,
    argv: &expected::BUN_ARGV,
    envp: &expected::BUN_ENVP,
};

/// The official build running the same script with its JIT.
const JIT: Demo = Demo {
    name: "Bun",
    files: crate::cell::bun_jit_files,
    argv: &expected::BUN_JIT_ARGV,
    envp: &expected::BUN_ENVP,
};

fn compiled_answers_as_on_linux() {
    javascript::answers_as_on_linux(&COMPILED);
}

fn a_compiled_cell_suspends_resumes_and_forks() {
    javascript::suspends_resumes_and_forks(&COMPILED);
}

fn compiled_copies_draw_different_random() {
    javascript::copies_draw_different_random(&COMPILED);
}

fn bun_answers_as_on_linux() {
    javascript::answers_as_on_linux(&JIT);
}

/// The compiled program has no write-or-execute range, the only memory a cell
/// may both write and run, once warm, and until then ran nothing it wrote.
/// Bun with its JIT does both, so the check can fail (spec `workloads`).
fn only_the_jit_has_memory_to_write_and_run() {
    for (demo, some) in [(COMPILED, false), (JIT, true)] {
        let Some(files) = demo.packed() else { return };
        let mut host = Host::new();
        crate::prof::start();
        let id = demo.warm(&mut host, &files, &["wait"]);
        let flips = crate::prof::stop().count(crate::prof::Count::WxFlips);
        let wx = host.suspend(id).expect("live").wx();
        assert_eq!(!wx.ranges().is_empty(), some, "{}: {wx:?}", demo.name);
        assert_eq!(flips > 0, some, "{}: {flips}", demo.name);
    }
}

/// `Bun.serve` answers a client on the cell's loopback as on Linux
/// (`cells/bun/serve.js`).
fn bun_serves_a_request() {
    let serve = Demo {
        argv: &expected::BUN_SERVE_ARGV,
        ..JIT
    };
    let Some(files) = serve.packed() else { return };
    let mut host = Host::new();
    let id = serve.spawn(&mut host, &files, &[]);
    host.run(|h| h.finished(id).is_some());
    let served = (Ending::Exit(0), expected::BUN_SERVE_STDOUT.into());
    assert_eq!(ended(&host, id), served);
}
