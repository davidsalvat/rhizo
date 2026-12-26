//! What a program does to start another in its place (change
//! `add-cell-processes`).

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(ranges_of_descriptors_close),
    ktest_case!(exec_in_place),
];

/// `close_range` closes a range or marks it close-on-exec, with the output
/// Linux gives (`cells/expected.rs`).
fn ranges_of_descriptors_close() {
    run_expected("exec");
}

/// A program starts another in its own place, and fails to, with what Linux
/// keeps and drops of the old one; then 20 times over. Every frame comes back.
fn exec_in_place() {
    let before = memory_balance();
    let image = crate::cell::test_image("replace");
    let mut files = rhizo_fs::Fs::new();
    files.put_file(b"/replace", image).expect("file");
    let mut host = Host::new();
    let cell = host.spawn_with_files(image, &[b"/replace"], files, true, false);
    let cell = cell.expect("spawn");
    host.run(|_| false);
    let output = threads::expected_output("replace").into();
    assert_eq!(ended(&host, cell), (Ending::Exit(7), output));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame back");
}
