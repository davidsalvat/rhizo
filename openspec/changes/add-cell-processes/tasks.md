# Tasks

Nothing below starts before `add-signals` phases 1 and 2 are in (2.4
for `SIGCHLD` posting). Each numbered task is one small pull request,
stacked in this order: the library first with host tests, then the
kernel on both architectures, then the host, snapshots, benchmarks and
`docs/security.md`, and the workloads last. Hotspots are touched only
where a task says so: `kernel/src/cell/host.rs` in 2.1 (hook H2 of
design D13), `bench/baseline.json` in 5.2, `docs/security.md` in 5.3.
Snapshot format version 22 is reserved for this change (task 4.1).

## 0. Design

- [x] 0.1 Proposal, design and delta specs of `add-cell-processes`, with `add-signals` in the same pull request; verify with `openspec validate add-cell-processes --strict`

## 1. Library (host tests)

- [ ] 1.1 The process record as plain data in `crates/rhizo-cell/src/procs.rs` (group, session, exit signal, ended records, pending request) and `Cell::proc` (design D3, D7, D9); verify `cargo test -p rhizo-cell procs`
- [ ] 1.2 `rhizo-cap`: the `procs` flag (inherited, given only by a holder), budget mode `family` drawing from the family root, orphans moved to the family root, the family's descendants counted at the root (design D1, D5, D7); verify `cargo test -p rhizo-cap family` (property: a family never holds more than its root's limits; a reserved sibling is never refused for the family's use)
- [ ] 1.3 The calls in `crates/rhizo-abi/src/process.rs`: flag checks of `fork`, `vfork`, `clone`, `clone3` (`threads.rs`'s `-ENOSYS` line hands over), `execve` and `execveat` argument copying with `E2BIG`, `wait4` options and status encoding, `setpgid`, `getpgid`, `getpgrp`, `setsid`, `getsid`, `getppid`, `close_range`, `TIOCGPGRP`/`TIOCSPGRP`/`TIOCSCTTY` as `ENOTTY` (design D2, D4, D7, D8, D9); verify `cargo test -p rhizo-abi process` (every flag of D2's table accepted or refused with its errno; `ENOSYS` without `procs`)
- [ ] 1.4 `rhizo-fs`: shared open file descriptions in a volume (offset and flags), files of a family volume mapped privately and started, Unix socket names in it (design D5); verify `cargo test -p rhizo-fs family` (two tables sharing a description see one offset; a mapping keeps the blocks of the `mmap`)
- [ ] 1.5 `rhizo-net`: family pipes (end of file at the last writer, `EPIPE` at the last reader, readiness and wake-ups across cells, `PIPE_CAP`) and one loopback network for a family (design D5); verify `cargo test -p rhizo-net family_pipe`

## 2. Kernel on both architectures

- [ ] 2.1 `fork` and `clone` of processes: the request queue and hook H2 in `Host::collect` (hotspot `host.rs`, one line), `serve_procs` with `copies` keeping one thread renamed to the child's number, the child entered in mode `family` with `procs`, egress and the parent's unlabelled handle, handle-backed descriptors closed (design D3, D6); `kernel/src/cell/procs.rs`, `kernel/src/tests/procs.rs` and the code map in `AGENTS.md`; verify the in-kernel `fork_copies_one_thread`, `fork_inherits_no_handle` and `fork_without_procs_is_enosys` on both architectures, in `ktest` and `ktest-smp`, and `cargo xtask bench --icount-only` with no gated count worse
- [ ] 2.2 The family: the volume made at the first fork, descriptions and pipes moved at each fork, sockets shared, one network, the shared meter (design D5); verify the in-kernel `family_shares_files`, `family_shares_offsets` (`{ echo a; /bin/echo b; echo c; } > out` with C programs), `family_pipes` and `family_budget_holds` on both architectures
- [ ] 2.3 Ends: hook H3 in `Host::cell_left` (`handles.rs`), ended records, `wait4` waiting as on descriptors, `SIGCHLD` through `add-signals`, automatic reaping, orphans to the family root, the root's end ending the family (design D7); verify the in-kernel `wait_for_children`, `sigchld_and_wait`, `orphans_go_to_the_root` and `family_ends_with_its_root` on both architectures and 4 CPUs
- [ ] 2.4 `execve` in place, `#!` scripts, `vfork` waiting for `execve` or the end, `posix_spawn` (design D2, D4); verify the in-kernel `exec_in_place`, `exec_script`, `exec_failure_goes_on` and `posix_spawn_static` (static glibc, `cells/c/spawn.c`, checked natively on Linux through `cells/expected.rs`) on both architectures
- [ ] 2.5 Process groups and sessions, `kill` and `wait4` of groups (design D9); verify the in-kernel `process_groups` and `group_kill` on both architectures
- [ ] 2.6 Hostile tests (design D10): `fork_bomb_in_a_family`, `processes_stay_in_the_family`, `clone_flags_fuzzed`, `exec_hostile_files`, and the random-calls test in a cell with `procs`; verify each on both architectures

## 3. The host

- [ ] 3.1 `rhizo run --procs` and the trailing byte of `run` and of a cell's `spawn` in version 6; `rhizo ps --tree` marking processes; `EBUSY` for suspend, resume, save, `rhizo fork` and templates of half a family; Ctrl-C of `rhizo attach` to the process group (design D9, D11); verify `cargo test -p rhizo-control procs` (round trip, absent byte, `Error::Version` for version 5), `cargo test -p rhizo-cli ps_tree_procs`, and the `control` test step (`rhizo run --procs` of a shell running a child, `ps --tree`, Ctrl-C ending the foreground child only)

## 4. Snapshots

- [ ] 4.1 Snapshot format version 22: the `procs` flag and mode in the tree section, the process section, shared descriptions and family pipes in the family root's snapshot, the decoding checks, the step from the version before it (21) and a recorded file of that version; a family suspended, resumed, saved and loaded through its root (design D11, D12); verify `cargo test -p rhizo-snapshot procs` and `version_21_file_upgrades`, and the in-kernel `family_across_suspend` (a pipeline waiting on a full pipe; eager and lazy resume; `rhizo save --tree` and load) on both architectures

## 5. Benchmarks and documents

- [ ] 5.1 `proc.fork_us`, `proc.spawn_us` and `proc.shell_us` in the `bench-cell` kernel and `xtask/src/bench.rs` (design D14); verify `cargo xtask bench` reports them on QEMU on both architectures (`proc.shell_us` where `bash` is packed), and `--icount-only` shows no gated count worse than the baseline before this change
- [ ] 5.2 Baselines of the three metrics in `bench/baseline.json` (hotspot) from one run on main; verify `cargo xtask bench --env ci --check` with a run of main
- [ ] 5.3 `docs/security.md` (hotspot): processes as cells, the family and its budget, no inherited authority, what a family shares and with whom (design D5, D6, D10); verify the `docs` job (links) and review

## 6. Workloads

- [ ] 6.1 Packing `bash` and the coreutils its scripts call (`xtask/src/dynamic.rs`), and the `bash` script workload with its differential check on Linux (design D15); verify `cargo xtask test --only ktest` runs it where the cells' architecture is the host's, and reports it as not run elsewhere
- [ ] 6.2 `git` (with `git-*` helpers and a `pre-commit` hook) and its differential check (design D15); verify as 6.1
- [ ] 6.3 CPython's `subprocess` (`run`, `Popen` with pipes, a timeout, `start_new_session`) in the CPython test cell, natively too (design D15); verify with CPython built
- [ ] 6.4 `gcc` compiling, linking and running a C program, and its differential check (design D15); verify as 6.1
