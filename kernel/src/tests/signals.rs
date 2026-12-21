//! Signals inside a cell (change `add-signals`): handlers entered and
//! returned from through glibc, default actions ending the cell, faults
//! and `SIGPIPE` raised by the kernel.

use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_raised_signal_runs_its_handler),
    ktest_case!(a_signal_without_a_handler_ends_the_cell),
    ktest_case!(a_handler_runs_on_the_alternate_stack),
    ktest_case!(glibc_handlers_behave_as_on_linux),
    ktest_case!(fault_to_handler),
    ktest_case!(a_fault_blocked_or_ignored_ends_the_cell),
    ktest_case!(sigpipe_default_ends),
    ktest_case!(sigpipe_ignored),
];

/// One part of `cells/c/signals.c`, alone in its cell: how it ended and
/// what it printed.
fn part(arg: &[u8]) -> (Ending, alloc::string::String) {
    part_of("signals", arg)
}

/// One part of the C program `name`, alone in its cell.
fn part_of(name: &str, arg: &[u8]) -> (Ending, alloc::string::String) {
    let mut host = Host::new();
    let id = spawn(&mut host, name, &[arg]);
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

/// Faults the kernel does not resolve enter the handler of their signal
/// with the `si_code` and `si_addr` Linux gives (`cells/c/faults.c`, its
/// output as on Linux): `SIGSEGV` for an address with no page and for a
/// write to a read-only page, `SIGILL`, `SIGBUS` for an access off its
/// alignment, `SIGTRAP`, `SIGFPE` for a division by zero on x86_64, and
/// `SIGSEGV` in a second thread; a write without a reader raises
/// `SIGPIPE`, except with `MSG_NOSIGNAL` (spec `linux-abi`, faults as
/// signals and `SIGPIPE`).
fn fault_to_handler() {
    run_expected("faults");
}

/// A fault whose signal is blocked, or ignored, ends the cell as faulted
/// with the kernel's report, nothing after it running (spec `linux-abi`,
/// faults as signals).
fn a_fault_blocked_or_ignored_ends_the_cell() {
    for arg in [&b"blocked"[..], b"ignored"] {
        let (ending, text) = part_of("faults", arg);
        assert_eq!(ending, Ending::Fault, "{text}");
        assert!(text.starts_with("faulting\n"), "{text}");
        assert!(!text.contains("still here"), "{text}");
    }
}

/// A write to a pipe without a reader at `SIGPIPE`'s default action ends
/// the cell by `SIGPIPE` (spec `linux-abi`, `SIGPIPE`).
fn sigpipe_default_ends() {
    assert_eq!(
        part_of("faults", b"pipe_default"),
        (Ending::Signal(13), "writing\n".into())
    );
}

/// With `SIGPIPE` ignored, the write returns `EPIPE` and the cell goes on
/// (spec `linux-abi`, scenario "Ignored SIGPIPE").
fn sigpipe_ignored() {
    assert_eq!(
        part_of("faults", b"pipe_ignored"),
        (Ending::Exit(0), "writing\nepipe ok\n".into())
    );
}
