# Tasks

Each numbered task is one small pull request, stacked in this order.
Phase 1 is library code tested on the host; phases 2 to 4 need it;
phase 5 comes last. Hotspot files (`AGENTS.md`, "Working with many
PRs") are touched only where a task says so: `kernel/src/cell/host.rs`
in 2.4 (hook H1 of design D10), `bench/baseline.json` in 5.2,
`docs/security.md` in 5.3. Snapshot format version 22 is reserved for
this change (task 4.1).

## 0. Design

- [x] 0.1 Proposal, design and delta specs of `add-signals`, with `add-cell-processes` in the same pull request; verify with `openspec validate add-signals --strict`

## 1. Library (host tests)

- [x] 1.1 Signal state as plain data in `crates/rhizo-cell/src/signals.rs` (actions, pending sets, the real-time queue of 64, per-thread entries), the `signals` field of `Cell`, the timer in `Threads` (`alarm` in `wake_at`, `next` and `expire_timers`), and its memory counted with the cell's records (design D2); verify `cargo test -p rhizo-cell signals` (coalescing, queue bound, a due timer reported by `next` while every thread waits) and `cargo xtask check`
- [x] 1.2 The calls in `crates/rhizo-abi/src/signals.rs`: `rt_sigaction`, `rt_sigprocmask`, `rt_sigpending`, `sigaltstack`, `kill`, `tgkill` and `tkill` of the caller itself, the choice of thread, `Outcome::Signal` (design D3, D4); `RtSigaction`, `RtSigprocmask` and `Sigaltstack` stop zeroing; verify `cargo test -p rhizo-abi signals` (old actions read back, `SIGKILL` and `SIGSTOP` refused, masks, `Outcome::Signal` only when a signal became deliverable)
- [x] 1.3 Frames and `rt_sigreturn` for both architectures, as pure functions over user memory: Linux's `rt_sigframe` layouts (offsets written out in the tests), FP/SIMD records, the red zone and alignment, `SA_ONSTACK`, sanitising of `pstate`, `rflags`, selectors, `pc`, `sp` and FP state (design D5); verify `cargo test -p rhizo-abi frames` (layouts, each refused field) and the property test `frame_round_trip` (any frame built is restored to the same registers)
- [x] 1.4 `Rights::SIGNAL` (bit 12) in `rhizo-cap`, in `TO_CELL`, with derivation, transfer and the exposure check (design D1); grants of it refused in control-protocol version 5 frames; verify `cargo test -p rhizo-cap signal_right` and `cargo test -p rhizo-control signal_right`

## 2. Kernel on both architectures

- [x] 2.1 Delivery in `kernel/src/cell/signals.rs`: at slice start, on `Outcome::Signal` and at timer interrupts in `slice.rs` and `gang.rs` (design D10), FP state saved before the frame, frames written through the pager; the AArch64 return page at `USER_END`; `Ending::Signal`; the code map in `AGENTS.md`; verify the in-kernel `raise_runs_the_handler`, `sigaltstack_handler` and `glibc_handler_returns` (static glibc, `cells/c/signals.c`, also checked natively on Linux through `cells/expected.rs`) on both architectures, in `ktest` and `ktest-smp`, and `cargo xtask bench --icount-only` with no gated count worse
- [x] 2.2 Faults as signals (the last `Trap::Fault` arm of `slice.rs` and `gang.rs`), forced default when blocked or ignored, and `SIGPIPE` on pipes and stream sockets (not `MSG_NOSIGNAL`, not `/run/rhizo` entries) (design D7); verify the in-kernel `fault_to_handler` (`SIGSEGV` with `si_addr`, `SIGILL`, `SIGBUS`, `SIGFPE` on x86_64), `sigpipe_default_ends` and `sigpipe_ignored` on both architectures, and the CPython test cell's `faulthandler` check with CPython built
- [x] 2.3 Interrupted and waiting calls: `EINTR` and restart by wait kind, the remaining time of sleeps, `rt_sigsuspend`, `pause`, `rt_sigtimedwait`, the masks of `ppoll`, `pselect6` and `epoll_pwait` (design D3, D6); verify the in-kernel `sa_restart_read`, `eintr_nanosleep`, `sigsuspend_and_pending` and `sigtimedwait` on both architectures and 4 CPUs
- [x] 2.4 Signals between cells: resolution under the sockets' lock, the notice table and its bounds, hook H1 in `Host::collect` (hotspot `host.rs`, one line), posting with `with_live`, suspended targets, `siginfo_t` per domain, `pidfd_send_signal` on `/run/rhizo/cell/<label>` (design D8); verify the in-kernel `signal_between_cells`, `signal_to_suspended_cell` and `signal_through_a_grant` on both architectures and 4 CPUs
- [x] 2.5 Hostile tests (design D13): `signals_stay_in_the_domain`, `signal_right_grants_only_signals`, `forged_sigreturn`, `signal_frame_nowhere`, `signal_storm`, `siginfo_hides_the_sender`, and the random-calls test with handlers installed; verify each on both architectures

## 3. Timers and the host

- [x] 3.1 The cell's timer: `setitimer`, `getitimer`, `alarm` on x86_64, re-arming, a template copy's timer due at once (design D3, D7, D11); verify the in-kernel `alarm_and_itimer` (a sleeping cell woken by its timer, a busy one interrupted within a tick) on both architectures, and CPython's `signal.alarm` and `signal.setitimer` in the CPython test cell with CPython built
- [x] 3.2 The host: the signal bytes of `kill` and `ended` in control protocol version 10, `rhizo kill --signal [--tree]`, Ctrl-C and Ctrl-\ in `rhizo attach` to the cell's process group and Ctrl-] to detach, named in `rhizo attach --help`, host signals in the audit log, and the host telling the control kernel so `SIGKILL` to a suspended cell ends it at once (design D8, D9); verify `cargo test -p rhizo-control kill_signal` (round trip, absent byte, `Error::Version` for version 9), `cargo test -p rhizo-cli attach_signals` (keys to requests, Ctrl-] detaching without a signal, the help text), and the `control` test step (`rhizo kill --signal TERM` of a cell with a handler, then of one without)

## 4. Snapshots

- [x] 4.1 Snapshot format version 22: per-thread and per-cell signal state, the timer as time left, the host-held pending set of a suspended cell, the record of a cell handle's descriptor opened with `O_PATH`, the checks of decoding, the upgrade step from the version before it (21) and a recorded file of that version (design D11); verify `cargo test -p rhizo-snapshot signals` and `version_21_file_upgrades`, and the in-kernel `signal_state_across_suspend` (pending signal, handlers, timer; eager and lazy resume, a snapshot file loaded) on both architectures

## 5. Benchmarks and documents

- [x] 5.1 `signal.raise_us`, `signal.rtt_us` and `signal.alarm_late_us` in the `bench-cell` kernel and `xtask/src/bench.rs` (design D12); verify `cargo xtask bench` reports them on QEMU on both architectures, and `--icount-only` shows no gated count worse than the baseline before this change
- [ ] 5.2 Baselines of the three metrics in `bench/baseline.json` (hotspot) from one run on main; verify `cargo xtask bench --env ci --check` with a run of main
- [x] 5.3 `docs/security.md` (hotspot): signals as notices, the authority rule, what `rt_sigreturn` loads, the bounds, the timing a signal carries between cells allowed to signal each other (design D13); verify the `docs` job (links) and review (text delivered in #771; folded in by the coordinator's PR)
