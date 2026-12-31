# Tasks

Each task is one small pull request. The steps are those of design D13, with what
each waits for. Hotspots: `kernel/src/cell/snapshot.rs` in 8.2,
`bench/baseline.json` in 9.2 and `docs/security.md` in 9.3; `host.rs` and
`sched.rs` do not change, and `slice.rs` gets one arm in 1.3, after `charge-slices-whole`. Snapshot format 24 and control protocol 21 are reserved
for this change. Every task that touches code all cells run shows, with
`cargo xtask bench --icount-only`, no gated count worse on either architecture.

## 0. Design

- [x] 0.1 The first version: proposal, design and delta specs; verify with `openspec validate add-cell-processes --strict`
- [x] 0.2 The design rewritten against today's main: crews, one account, one table of files, flat in the tree, the new cut; verify with `openspec validate add-cell-processes --strict`

## 1. `execve` in place (waits for nothing)

- [x] 1.1 `close_range` with `CLOSE_RANGE_CLOEXEC` (`CLOSE_RANGE_UNSHARE` changes nothing in a cell of one thread, and is `EINVAL` with more, as threads have one table); verify `cargo test -p rhizo-abi close_range` and `cells/c/exec.c` natively and in the kernel on both architectures
- [x] 1.2 A program loaded in pieces of at most 512 pages, its place kept between two (`rhizo-cell`, `rhizo-abi`'s `exec`), with no change for the host's loads (design D4); verify `cargo test -p rhizo-cell` and `-p rhizo-abi exec`: cut at every piece, the space is the same as in one go, and given up at any piece every frame comes back
- [x] 1.3 `execve` and `execveat` for a cell of one thread, `#!` scripts, the change that cannot fail, the old space given back (design D4), with an assertion that the cell has one thread from leaving the old tables to the end of freeing them, so that no other CPU enters it (6.3 brings several to the same arm); verify the in-kernel `exec_in_place`, `exec_script`, `exec_failure_goes_on` (each errno, a file rewritten during the load, a limit reached at each piece), `exec_gives_the_cpu_back`, `exec_across_suspend`, `exec_ends_with_its_cell` (killed, and stopped at a limit, in the middle of a load: every frame and charge comes back), `exec_maps_anew` and `exec_maps_anew_on_every_cpu` (the new program reads other bytes at an address the old one had just read; with KPTI on and off on x86_64), `exec_starts_clean` (the old one fills the general, vector and x87 registers, the flags and the TLS base; one CPU and 4), `exec_closes` (each kind of D4's table that a cell can hold alone, in a copy too; without memory for the copies, the host test `closing_asks_for_what_it_copies`) and `exec_stays_exposed`, on both architectures and 4 CPUs
- [x] 1.4 `proc.exec_us` (design D14); verify `cargo xtask bench` reports it on QEMU on both architectures

## 2. The records (beside 1)

- [x] 2.1 `crates/rhizo-cell/src/procs.rs`: members, parents, groups, sessions, ends, orphans, reaping (design D7, D9), and the status `wait4` gives; verify `cargo test -p rhizo-cell procs`, with the property test of D7: members within the limit, every parent live or the lead, every end reported once

## 3. The account (after the open changes of `Meter`)

- [x] 3.1 The account in `crates/rhizo-cell/src/quota.rs`, and how a `Meter` leads to it (design D5); verify `cargo test -p rhizo-cell account` (property, with several threads: never above the limit, never below what is held, `RESERVE` never above the free frames nor short of what is promised, a carve and an end beside charges, zero at the end)
- [x] 3.2 Copies of shared pages charged to it, and a cell of a crew that asks what it has left, or whether it may take a page, answered with the figures of the account by its own meter (design D5, "The meter answers for the account"); verify the in-kernel `a_crew_pays_for_its_copies` and `a_crew_forks_and_ends_on_every_cpu` on both architectures and `cell.cow_fault_insns`, `cell.fork_insns`, `cell.resume_insns` and `cell.switch_insns` level (done on x86_64; AArch64 is frozen, #867)
- [x] 3.2b What a crew is given after a look at what it has left (design D5's table): its files, channels and KV blocks (`changes.rs`, `modules.rs`, `leaving.rs`, `accel.rs`, `rhizo-abi`'s `take_copy`) are charged before the memory is relied on, what it keeps whatever the limit is brought to the account, and the account ends with the last meter; verify the in-kernel `a_crew_counts_before_it_relies_on_a_look`, in which another process takes the last frames between the look and the taking, and the counts of 3.2 level (done on x86_64; AArch64 is frozen, #867)
- [x] 3.2d A lead with its account under what the host and its parent do to limits (`tree.rs`, `children.rs`, `admit.rs`): a limit below what is used is refused before the tree changes, and a child cell is carved from it; verify the in-kernel `a_lead_and_its_limits`, with what is set aside looked at after every step, and with three processes under a parent: the parent's sum and room are those of one cell with the same pages; and `a_leads_limit_moves_beside_its_processes`, with processes taking on every other CPU (done on x86_64; AArch64 is frozen, #867)
- [x] 3.2c A lead alone parked, suspended and resumed (`park.rs`, `snapshot.rs`, `snapshot/restore.rs`): the account goes whole into what is held for it and comes back whole, and the part of its own a cell has of what is set aside (`hold_own`, `own_is_back`) counts once; a crew with processes and a copy of a lead are refused (as `EBUSY` with 7.1); verify the in-kernel `a_lead_is_captured_once` and the counts of 3.2 level (done on x86_64; AArch64 is frozen, #867)

## 4. The tree (after the kernel part of `tree-in-parts`)

- [x] 4.1 `rhizo-cap`: the flag `procs`, mode `crew`, the party of a cell, and grants held by the party (design D1, D6); verify `cargo test -p rhizo-cap crew` (property: a crew's nodes are children of its lead, reserve nothing and hold no grant of their own; a reserved sibling is never refused for the crew's use)

## 5. The files (after `bound-file-copies`' work in `Tables`)

- [x] 5.1 `Tables` in two halves, with no change in behaviour (design D5); verify `cargo test -p rhizo-fs` with no test changed but the path of a field, and the file metrics and counts level
- [x] 5.2a The shared half behind its lock: a process joins by `fork`, closes what it has and leaves; common offsets, pipes across processes, each process's half back after any piece (design D5); verify `cargo test -p rhizo-fs crew` (property against a model of Linux's open files)
- [x] 5.2b What looks at one process today and must look at the crew, and whom a change wakes; verify `cargo test -p rhizo-fs crew`, each with its test:
  - An entry of an `epoll` list names its description beside the number, as on Linux: one process that closes its number does not take another's interest away, and the entry goes when the description ends (`a_close_leaves_anothers_interest`). A cell of one process keeps today's rule, also after a second one came and went (`an_epoll_list_of_one_then_two_then_one`, with a duplicated descriptor).
  - A directory another process works in is removed or renamed over only as Linux has it, and that process then reads what it reads there (`a_directory_another_works_in`).
  - A file another process runs is refused for writing, `ETXTBSY`, and stays while it runs (`a_program_another_runs_is_not_written`).
  - A record lock (`F_SETLK`) belongs to the process that took it: another one meets it, no child inherits it, and only its owner's closes and end let it go (`a_record_lock_is_one_processes`).
  - The host's number of descriptors bounds the crew's open descriptions (design D5, "How many descriptors"), with its scenario in `isolation`'s delta (`a_crew_holds_the_files_of_one_cell`), and one process never meets that bound (`one_process_never_meets_the_crews_bound`: a property of random opens, `dup`s, pipes, handles sent and received, closes and lowered numbers, against the numbers alone).
  - A change to a pipe, an event counter or an `epoll` instance names the processes that wait on it, given out after the lock (`a_change_wakes_those_that_wait`).
- [x] 5.2c (done on x86_64; AArch64 is frozen, #867) `rhizo-abi`: the file calls of a process in pieces, one lock hold each (design D5), in four steps, each with the counts of a cell without `procs` level:
  - [x] 5.2c1 (done on x86_64; AArch64 is frozen, #867) The files as a type the kernel gives, with `look` and `on`, and every access through them; what a check decides goes in one piece with it where the two are side by side. Verify the tests of `rhizo-abi` as they are; that a process alone in its crew gets from random calls what a cell gets (`a_process_alone_in_its_crew_is_as_a_cell`); `cell.tcp_resume_insns` and boot within their gates, and at most 300 KiB more of a release control kernel with the calls compiled twice.
  - [x] 5.2c2a (done on x86_64; AArch64 is frozen, #867) What a call counts, in a crew: what its own pieces changed, measured in the hold and settled after it; what it copies of files that others hold, once. Verify `what_two_processes_change_is_counted_once`: random calls of one process with another that changes the same files each time the lock is free, and at the end the two have counted what there is; and the two asked to copy the same (`what_two_ask_to_copy_is_counted_once`, `each_counts_the_blocks_it_copies`).
  - [x] 5.2c2b (done on x86_64; AArch64 is frozen, #867) Calls on names and descriptors by two processes: no file block allocated or freed under the lock, and nothing added past what was counted before it. Each check left apart from what it decides is closed, or said to be harmless, with a test where it is of a right, a limit or a descriptor's number. Verify with a lock of the tests that fails on a charge or a block while it is held; `a_write_adds_what_it_asked_for`, `a_cut_copies_what_it_asked_for`, `a_name_its_socket_refuses_goes` and `a_process_releases_what_it_let_go_of`.
  - [x] 5.2c3 (done on x86_64; AArch64 is frozen, #867) `read` and `write`: what a call reads and moves of an offset goes in one hold. A page of the process that must be brought in or copied ends the piece, which leaves the offset where the bytes got to, and is made ready outside. A call of several pieces keeps its turn: verify `records_of_two_processes_stay_whole`, two processes that write records under and over 64 KiB, some from pages not yet present, through one description and through two with `O_APPEND`, seen to fail without the turn; and that a turn goes with its call however that ends, with no memory for its page among the ways, and is there again in a copy of the crew and after a load (`a_turn_ends_with_its_call`).
  - [x] 5.2c4 (done on x86_64; AArch64 is frozen, #867) Pipes, event counters, `poll`, `select` and `epoll`: waiting and waking. Verify that a `read` that waits on a pipe leaves another process free at every other descriptor and at that one (`a_read_that_waits_holds_nobody`), and that a socket or a pipe that gets ready between the look and the wait is seen (`what_gets_ready_in_between_is_seen`, seen to fail with the two steps the other way round); that a one-shot event goes to one of two that wait (`a_one_shot_event_goes_to_one`).

## 6. Processes in the kernel (after 1 to 5)

- [ ] 6.1 `fork` and `clone` of processes, `Wait::Reply`, one network, `getppid`, the flag checks of D2's table (design D2, D3, D5, D6); verify the in-kernel `fork_copies_one_thread`, `fork_without_procs_is_enosys`, `fork_is_not_interrupted`, `a_crew_shares_files_and_offsets`, `a_crew_shares_its_grants` and `a_crew_holds_its_limit`, on both architectures and 4 CPUs. The crew's own numbers with it (design D8): the in-kernel `a_crew_numbers_its_processes` (a lead is 1 and stays so when it is moved, promoted, resumed and copied; a cell without `--procs` reads what it reads today) and the host test `numbers_do_not_wrap` (`EAGAIN` after 2^31 - 1); the change of `linux-abi`'s "Identifiers per domain" goes in this change's delta In these steps:
  - [x] 6.1a (done on x86_64; AArch64 is frozen, #867) What a call asks for, and the thread that waits for it: the flags of D2, `Wait::Reply`, the answer, and the copy as a process of one thread. No cell may make one yet, so every such call is `ENOSYS` as before. Verify `cargo test -p rhizo-abi process` and `signals_end_no_fork`
  - [ ] 6.1b The host makes it: the queue, the copy entered under the lead in mode `crew`, its files as a process of the crew's (`rhizo-fs`), its account, the numbers of D8, `getppid`; with the conditions below

  **Condition:** a lead that was parked, or suspended and resumed, counts for itself; its next process makes the account again, also when pages of the lead are still to be restored. `start_crew` refuses then, so the process waits until they are, or is refused, and never runs uncounted: the in-kernel `a_resumed_lead_makes_its_account_again`, parked and resumed at once and lazily, with the sums of `a_lead_and_its_limits` after it.

  **Condition:** `fork` makes sure of the room in the table of descriptions for the new process's two places before that process exists, as for its places in the lists of who waits.

  **Condition:** a process that is woken for its files makes its calls that wait for a disk again as well as those on descriptors (`Abi::disk_answered` beside `wake_io`): a call that waits for another's turn is among the first. Every thread that ends does so in a call or has its turn ended for it, and a copy of a crew takes its turns again (`Abi::take_turns`).

  **Condition:** before the first crew is made, no setter of a `Meter` is left that a crew's meter only avoids by a debug assertion (design D5): each handles the account, or refuses in a release build too.

  **Condition:** the files of a crew are copied by a function of the crew, which gives the copy tables of its own, counted before the lock (design D5), with `a_crew_goes_on_after_a_copy`: a copy between any two pieces, both sides changed after it, neither sees the other's.

  **Condition:** copies of a lead (host fork, template, saved file) are refused until the in-kernel `copies_of_a_lead_draw_other_numbers` passes: a program linked with OpenSSL, CPython (`secrets`, `ssl.RAND_bytes`) and Node.js (`crypto.randomBytes`), each with its generator already used, copied by a fork, twice from one template, and twice from one saved file, and a copy copied again. What source and copies draw next all differs, each from each. The same test takes a root loaded from a file beside its running source, both without `--procs`, where today's rule holds by the number skipped. By test, not by reading (design D8). How a copy of a lead is counted (`copies`, `fork_meter`, `freeze`, `file_template`, saves) comes with it. With it `a_copy_answers_a_new_number` (`getpid` new in its line, `kill` and `tgkill` by both numbers, `raise`, `abort` and `pthread_kill` of glibc in a copy, `$!` still good, a suspend and resume changing neither)
- [ ] 6.2 Ends, orphans, `wait4`, `SIGCHLD` (design D7); verify the in-kernel `wait_for_children`, `sigchld_and_wait`, `orphans_go_to_the_lead` and `a_crew_ends_with_its_lead`, likewise
- [ ] 6.3 `vfork`, `posix_spawn`, `execve` in a cell with several threads, and a load in a crew that counts its files' blocks from its start (design D2, D4); verify `posix_spawn_static` (`cells/c/spawn.c`, natively too), `exec_ends_the_other_threads` and `a_load_counts_its_files` (a process removes and rewrites the program others are loading, over and over: the crew stays within its limit)
- [ ] 6.4 Signals within a crew, groups and sessions (design D9); verify the in-kernel `any_process_signals_any_other`, `process_groups`, `group_kill` and `a_number_names_only_a_process` (a cell of the domain, one below the lead and one the crew has a handle on: `ESRCH` for each)
- [ ] 6.5 The hostile tests of design D10, and the random-calls test in a crew; verify each on both architectures

## 7. The host

- [ ] 7.1 Control protocol 21, `rhizo run --procs` with its defaults and its refusal of `unlimited`, `ps --tree`, `EBUSY` for one process and, until 8.2, for a crew with processes, Ctrl-C to the group (design D9, D11); verify `cargo test -p rhizo-control procs`, `cargo test -p rhizo-cli procs`, and the `control` step running a shell with a child

## 8. Snapshots (after 7 and the marks of `tree-in-parts`)

- [ ] 8.1 Snapshot format 24: records, the shared half once, with the members' `F_SETLK` ranges (after `add-file-locks`), the description an `epoll` entry names and the directory each process works in (removed ones too), the checks of decoding (of a crew that is one process again too, whose `epoll` lists may hold an entry of a closed number), the step from 23 and a recorded file of that version, and each cell's executable (design D12); verify `cargo test -p rhizo-snapshot procs`, with hostile bytes, and `an_executable_written_over_is_saved` (a cell whose program was written over, and one whose was removed, saved and loaded: `/proc/self/exe` reads the old bytes, equal blocks stored once)
- [ ] 8.1b The page records' bit of a private file mapping (after 8.1 and `PageFlags::FILE` of `add-bun-workload`): kept by a page restored as clean, and 512 records join only if they agree on it; verify `cargo test -p rhizo-snapshot file_pages`, a write-or-execute page of a file and a file of version 23 (no page has it) among its cases
- [ ] 8.2 A whole crew suspended, resumed, saved, loaded and forked (design D11); verify the in-kernel `a_crew_across_suspend` (a pipeline waiting on a full pipe, a parent in `vfork`, a member kept out of a range another holds; eager and lazy resume) and `a_forked_crew_keeps_its_numbers`, and the `control` step, on both architectures

## 9. Benchmarks, documents, workloads (after 6 and 7)

- [ ] 9.1 `proc.fork_us`, `proc.spawn_us` and `proc.shell_us`, and `rhizo fork` of a 50 MiB lead with and without `--procs`, time and memory (design D11, D14); verify `cargo xtask bench` reports them on QEMU on both architectures, and the last two figures are in design D11
- [ ] 9.2 Baselines of the new metrics in `bench/baseline.json` (hotspot), from runs of main; verify `cargo xtask bench --env ci --check`
- [ ] 9.3 The text for `docs/security.md` (hotspot): a crew is one party, its account and lock, what is inherited, what a snapshot holds; and for users, that a copy of a cell goes on with the same series of CPython's `random` unless the program seeds it again; verify by review
- [ ] 9.4 `bash` with the coreutils its scripts call, checked against Linux (design D15), and what loading private programs again costs it (D4); verify `cargo xtask test --only ktest` where the cells' architecture is the host's, and that it is reported as not run elsewhere
- [ ] 9.5 `git` with a hook; verify as 9.4
- [ ] 9.6 CPython's `subprocess` (design D15), natively too; verify with CPython built
- [ ] 9.7 `gcc` compiling, linking and running a program; verify as 9.4
- [ ] 9.8 Cheap forks of a lead: settle with `count-inherited-memory` how a crew can share pages with a copy outside it, from 9.1's figures (design D5, D11). `--procs` does not become a default before this; verify a crew and its copy share pages with neither above its limit (property), or the design says why not
