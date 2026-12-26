//! What a program does to start another in its place (change
//! `add-cell-processes`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(ranges_of_descriptors_close)];

/// `close_range` closes a range or marks it close-on-exec, with the output
/// Linux gives (`cells/expected.rs`).
fn ranges_of_descriptors_close() {
    run_expected("exec");
}
