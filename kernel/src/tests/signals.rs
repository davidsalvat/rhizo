//! Signals inside a cell (change `add-signals`): handlers entered and
//! returned from through glibc, default actions ending the cell.

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_raised_signal_runs_its_handler),
    ktest_case!(a_signal_without_a_handler_ends_the_cell),
    ktest_case!(a_handler_runs_on_the_alternate_stack),
    ktest_case!(glibc_handlers_behave_as_on_linux),
];

/// One part of `cells/c/signals.c`, alone in its cell: how it ended and
/// what it printed.
fn part(arg: &[u8]) -> (Ending, alloc::string::String) {
    let mut host = Host::new();
    let id = spawn(&mut host, "signals", &[arg]);
    host.run(|h| h.finished(id).is_some());
    ended(&host, id)
}

/// `raise` with a handler installed: the handler runs, then the program
/// carries on after `raise` (spec `linux-abi`, delivery to handlers).
fn a_raised_signal_runs_its_handler() {
    assert_eq!(part(b"raise"), (Ending::Exit(0), "raise ok\n".into()));
}

/// `SIGUSR1` with its default action ends the cell by that signal, and
/// nothing after `raise` runs (spec `linux-abi`, default actions; `cells`, ending by a signal).
fn a_signal_without_a_handler_ends_the_cell() {
    assert_eq!(part(b"default"), (Ending::Signal(10), "raising\n".into()));
}

/// A handler installed with `SA_ONSTACK` runs on the stack `sigaltstack`
/// gave (spec `linux-abi`, delivery to handlers).
fn a_handler_runs_on_the_alternate_stack() {
    assert_eq!(part(b"altstack"), (Ending::Exit(0), "altstack ok\n".into()));
}

/// Every part of the program, with the output Linux gives
/// (`cells/expected.rs`): `SA_SIGINFO`, masks, registers and FP state kept
/// across a handler, nested handlers, `SA_RESETHAND`, and signals between
/// threads, one of them spinning without a system call.
fn glibc_handlers_behave_as_on_linux() {
    run_expected("signals");
}
