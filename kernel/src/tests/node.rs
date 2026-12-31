//! Node.js (C.3), alone in the kernel built with Node.js embedded (change
//! `add-node-workload`), whose VM has the memory it needs.

use super::javascript::{self, Demo};
use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(console_output_works),
    ktest_case!(node_answers_as_on_linux),
    ktest_case!(a_node_cell_suspends_resumes_and_forks),
    ktest_case!(copies_draw_different_random),
];

/// The official build, run unmodified with its JIT (spec `workloads`,
/// change `node-jit`).
const NODE: Demo = Demo {
    name: "Node.js",
    files: crate::cell::node_files,
    argv: &expected::NODE_ARGV,
    envp: &[],
};

fn node_answers_as_on_linux() {
    javascript::answers_as_on_linux(&NODE);
}

fn a_node_cell_suspends_resumes_and_forks() {
    javascript::suspends_resumes_and_forks(&NODE);
}

fn copies_draw_different_random() {
    javascript::copies_draw_different_random(&NODE);
}
