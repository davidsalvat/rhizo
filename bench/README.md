# Benchmarks

`cargo xtask bench` builds the release kernel and boots it repeatedly on every
virtual machine monitor available on the host (QEMU `microvm`, QEMU `q35`,
Firecracker, Cloud Hypervisor), next to a reference Linux guest booted the same
way. Firecracker and Cloud Hypervisor need KVM.

## Known issues

- AArch64 is frozen (change `freeze-aarch64`): CI no longer counts it, and the
  `ci-arm` baseline keeps the last figures, of 27 December 2026.
- The arm64 reference kernel (Firecracker's CI build) has no PL011 driver,
  which is the UART of QEMU `virt` and Cloud Hypervisor, so on AArch64 the
  reference Linux guest is measured on Firecracker only. A reference kernel
  with both drivers would fix this.
- No GitHub-hosted ARM runner accelerates a guest (see "AArch64 in CI"
  below), so AArch64 CI runs are emulated: CI gates AArch64 on instruction
  counts only, and AArch64 timings need the `dedicated` environment.
- The reference Linux guest is not measured on QEMU `microvm`: it resets right
  after KASLR setup, before `/init`, both with and without KVM. It is measured
  on QEMU `q35`, Firecracker and Cloud Hypervisor.

## Metrics

| Metric | Kind | Meaning |
|---|---|---|
| `boot.time_to_ready_ms/<guest>/<vmm>` | timing | Host wall clock from launching the VMM to the `rhizo-ready` line |
| `boot.kernel_cycles/rhizo/<vmm>` | timing | TSC cycles from the first kernel instruction to ready |
| `image.size_bytes` | deterministic | Size of the release kernel image |
| `memory.kernel_pt_frames` | deterministic | Frames used by the kernel's page tables |
| `cell.spawn_us/rhizo/<vmm>` | timing | Time to create the `hello` cell (tables, image, stack; the image copied from its executable kept loaded, see below), measured inside the kernel over 101 runs per boot (`bench-cell` build) |
| `cell.run_us/rhizo/<vmm>` | timing | Median time from spawn to the cell's exit and teardown (every frame returned) |
| `cell.pt_frames` | deterministic | Page-table frames of the `hello` cell's own half |
| `cell.switch_ns/rhizo/<vmm>` | timing | Time per switch between two cells yielding to each other (system call in, scheduler, system call out), with address-space tags (ASID/PCID) |
| `cell.suspend_us/rhizo/<vmm>` | timing | Suspending the `ballast` cell (8 MiB written) into a snapshot, its frames moved into it (change `incremental-suspend`), median of 14 |
| `cell.suspend_p90_us/rhizo/<vmm>` | timing | The 90th percentile of those 14 suspends, the boot's first included: where memory the host never backed shows (design D1 of `incremental-suspend`). The snapshots exported for `cell.snapshot_export_us` are taken after them |
| `breakdown.suspend.after_export_us/rhizo/<vmm>` | timing, not gated | The same suspend, right after the boot's first export: that one writes 8 MiB at the top of memory, which the host may not have backed yet, and the next suspend pays for it (design D5 of `report-what-stays-free`) |
| `cell.suspend_diff_us/rhizo/<vmm>` | timing | The second suspend of the comparison's agent with 8 MiB of state, suspended, resumed and sent one request first, median of 7 (design D4 of `incremental-suspend`) |
| `cell.suspend_diff_bytes` | deterministic | That second snapshot's diff size: its heap bytes, which hold the pages it copied |
| `cell.save_diff_us/rhizo/<vmm>` | timing | A diff save of the comparison's agent with 8 MiB of state (task 4.1 of `diff-save`): saved with tracking, then resumed, sent one request, suspended and saved as a diff of the save before, the kernel's export alone (the file laid out, sealed and its pages marked clean, not sent), median of 7 |
| `cell.save_diff_bytes` | deterministic | The last of those diffs' file bytes |
| `cell.track_fault_insns/rhizo/<vmm>-icount` | instructions | A cell's first write to a clean page, its trap included: `ballast` with 1 MiB resumed eagerly and run until it checked its pages, after a tracked save less after a plain suspend, for `write` (every page) less `first` (only the first), over the 255 pages between them; medians of 7 (counted under `-icount` and by a PMU only) |
| `cell.resume_us/rhizo/<vmm>` | timing | Lazy resume of that snapshot until the cell can run (pages come back on first touch) |
| `cell.resume_eager_us/rhizo/<vmm>` | timing | Eager resume: every page restored before the cell runs (the baseline lazy resume is measured against) |
| `cell.resume_touch_us/rhizo/<vmm>` | timing | Lazy resume plus the cell reading every page and exiting |
| `cell.snapshot_bytes` | deterministic | Size of that snapshot: the bytes it holds, its heap bytes and the frames it refers to (change `incremental-suspend`) |
| `cell.snapshot_export_us/rhizo/<vmm>` | timing | That snapshot exported to bytes with its CRC-32C (computed by the CPU's CRC instructions where it has them, change `fast-mem-primitives`), median of 7: what saving a snapshot file costs in the kernel |
| `cell.snapshot_import_us/rhizo/<vmm>` | timing | Those bytes checked (header, checksum) and decoded into a snapshot, median of 7: what loading a snapshot file costs in the kernel |
| `cell.fork_us/rhizo/<vmm>` | timing | Forking a cell with 50 MiB written (frozen as a template): shares its page tables, copies nothing |
| `cell.fork_touch_us/rhizo/<vmm>` | timing | That fork plus the child writing every page (copy-on-write of all 50 MiB) until it exits |
| `cell.fork_pt_frames` | deterministic | Frames a fork allocates (the child's root only) |
| `cell.large_write_bytes` | deterministic | Memory a copy of a template holding 8 MiB in 2 MiB pages (`ballast first 8`) takes from its spawn until it has written one byte of them, the second copy: the root, the tables made its own, the stack page and the one 4 KiB page written, since a copy-on-write of a 2 MiB page splits it and copies only the page written (change `cow-small-pages`) |
| `cell.spawn_from_template_us/rhizo/<vmm>` | timing | Starting `hello` from a frozen template (a fork) and running it to its exit, against `cell.run_us` from the executable |
| `workload.cold_us/rhizo/<vmm>` | timing | A real static glibc program (`libc_warm`: prime sieve warm-up, then one answer) started from its executable and run to its exit |
| `workload.warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off a template frozen after the warm-up |
| `workload.wasm_cold_us/rhizo/<vmm>` | timing | A WebAssembly tool (`cells/wasm/tool.wat`, counting the words of a built-in request) run by the `wasmi` interpreter in the static `wasm` cell, started from its executable and run to its exit: interpreter start, module validated, compiled and instantiated, answer (change `add-wasm-cell`) |
| `workload.wasm_warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off a template frozen once the module is instantiated (`wasm wait`) |
| `workload.python_cold_us/rhizo/<vmm>` | timing | MicroPython (static, pinned v1.24.1) answering one request (`cells/python/rhizo_demo.py`, imported from the cell's files) started from its executable: interpreter start, imports, warm-up, answer. Measured only where MicroPython is built (`RHIZO_MICROPYTHON_SRC`, set in CI) |
| `workload.python_warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off MicroPython frozen after its warm-up |
| `workload.cpython_cold_us/rhizo/<vmm>` | timing | CPython (static, pinned 3.13.18) answering one agent tool call (`cells/python/agent_demo.py`: JSON, regular expressions, dates, a CRC) started from its executable, with the standard library it imports as compiled modules in the cell's files: interpreter start, imports, warm-up, answer, exit. Measured only where CPython is built (`RHIZO_CPYTHON_SRC`, set in CI) |
| `workload.cpython_warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off CPython frozen after its warm-up |
| `workload.cpython_save_step_us/rhizo/<vmm>` | timing | The CPython agent suspended once warm and saved as `rhizo save` does, a step at a time, but with nowhere to send: the longest that one step held the CPU, which no cell runs on meanwhile. Median over 7 saves (change `speed-up-snapshot-transfers`) |
| `workload.cpython_save_beside_us/rhizo/<vmm>` | timing | What a resume during that save does first, in one hold: a second snapshot for the cell, one more reference for each frame |
| `workload.cpython_save_sum_us/rhizo/<vmm>` | timing | One pass over that save's file for its checksum, all steps together; a save takes it twice |
| `workload.agent_cpython_turn_us/rhizo/<vmm>` | timing | One turn of the CPython agent (`cells/python/agent_loop.py`) as it times itself: the conversation sent over a kept-alive HTTP connection to the host's fake model (`llm=` on the command line, answering at once), the JSON answer parsed, the tool run (a computation, a file written and read back), the result appended. Median of turns 2 to 8 of 3 runs (the first turn connects and runs cold code). The gate compares the lowest boot ("Figures with two levels"). Needs CPython and a network card |
| `workload.agent_cpython_model_us/rhizo/<vmm>` | timing | The part of those turns spent on the model: from sending the request to having read the whole answer (network card, TCP, the host's server), as the agent times it. The gate compares the lowest boot too |
| `workload.agent_suspend_resume_us/rhizo/<vmm>` | timing | In the same runs, the agent suspended in its pause after a turn and resumed eagerly (every page back, nothing left to page faults), its connection to the model parked in the kernel meanwhile |
| `workload.agent_fork_us/rhizo/<vmm>` | timing | In the same runs, the agent frozen at its decision point as a template and three cells started from it, each told its branch in `/branch`, until every branch has printed its first line |
| `workload.dynamic_run_us/rhizo/<vmm>` | timing | The dynamically linked `hello` (`cells/c/dynamic/hello.c`, glibc) started from the cell's files and run to its exit: the kernel maps it and `ld.so`, `ld.so` maps `libc.so.6` with `mmap` of files, relocates and runs `main`; file pages come from frames kept by content after a first run (change `add-dynamic-linking`). Robust figure over 25 runs; compare with `cell.run_us` (a static `hello`). Its count (`workload.dynamic_run_insns`) is what a start pays to find its file pages in the page cache |
| `workload.dynamic_template_us/rhizo/<vmm>` | timing | The same program forked from a template frozen once it printed `ready` (`hello wait`), its libraries mapped and relocated: what a dynamically linked program costs once a template absorbs the dynamic linking |
| `workload.image_run_us/rhizo/<vmm>` | timing | The same `hello` as a command of an image that stays loaded, as `rhizo run --image` starts it: looked up on `PATH` in the image's files, built a step at a time and run to its exit. The image is not published, so the cell copies the pages it maps (design D7 of `add-images`). Robust figure over 25 runs. Its count is `workload.image_run_insns` |
| `workload.image_run_published_us/rhizo/<vmm>` | timing | The same with the image published, so that cells of any domain map the same pages: what not publishing it costs a start |
| `workload.numpy_cold_us/rhizo/<vmm>` | timing | numpy from its manylinux wheel in a dynamically linked CPython (pinned 3.13.18, change `add-pip-packages`): the interpreter started from the cell's files, `import numpy` (its extension modules and OpenBLAS opened with `dlopen`), array operations, a linear solve, a ufunc and a 64x64 matrix product (`cells/python/numpy_demo.py`), exit. Measured by a `bench-cell` kernel of its own, the only one embedding the packages (feature `packages`), in a 1 GiB VM; robust figure over 10 runs after a first that fills the page cache. Measured only where CPython is built (`RHIZO_CPYTHON_SRC`, set in CI) |
| `workload.numpy_warm_us/rhizo/<vmm>` | timing | The same computation from a cell forked off a template frozen once numpy was imported (`numpy_demo.py wait`): import once, fork many |
| `module.add_us/rhizo/<vmm>` | timing | Modules (task 5.1 of `add-cell-modules`, design D8), measured by the numpy kernel after numpy: an agent of the packages' CPython (`cells/python/module_agent.py time 6`) adds module `python` (the `repl:python` server of `rhizo_module.py` frozen at `warm`, importing nothing) six times, each from its `add` request on the agent's kernel endpoint to the module's reply to a first, empty request, timed by the agent; robust figure. Against `workload.cpython_warm_us`: a copy of a warm template, entered in the tree with its channel to the agent |
| `module.add_numpy_us/rhizo/<vmm>` | timing | The same for module `numpy` (the server that imported numpy), against `workload.numpy_warm_us` |
| `module.extra_bytes/rhizo/<vmm>` | size | Memory each extra `python` child takes, idle in its read after its first reply: the VM's free memory after the agent's first child less that after its sixth, over five. Against `cell.idle_bytes`: what a copy of a warm interpreter keeps of its own |
| `module.file_bytes/rhizo/<vmm>` | size | A `python+numpy` sub-template's file as a delta against its base (D4): a base template (`module_agent.py base`, frozen at `warm`) and a copy of it frozen once it imported numpy, both exported, and the copy's file made a delta against the base's with `rhizo_snapshot::delta` |
| `module.full_file_bytes/rhizo/<vmm>` | size | The same sub-template's file in full, what `module.file_bytes` is measured against |
| `workload.node_cold_us/rhizo/<vmm>` | timing | Node.js (the official v24.22.3 build, dynamically linked, run unmodified with `--jitless`) answering one agent tool call (`cells/node/demo.js`: JSON, regular expressions, a fold through composed closures) started from the cell's files: `ld.so` and its libraries, Node.js and V8 start-up, warm-up, answer, exit. Median of 7 after a first spawn that fills the page cache, from a kernel built with Node.js embedded in a VM of 1 GiB (change `add-node-workload`). Measured only where Node.js is packed (`RHIZO_NODE`, set in CI); `--workload node` measures it alone |
| `workload.node_warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off Node.js frozen after its warm-up (its seven threads included) |
| `workload.node_jit_cold_us/rhizo/<vmm>` | timing | `workload.node_cold_us` with V8's JIT (no `--jitless`): its code in write-or-execute pages, each changed between writing and running on a fault, never both (change `node-jit`) |
| `workload.node_jit_warm_us/rhizo/<vmm>` | timing | `workload.node_warm_us` with V8's JIT, from a template frozen after a warm-up with its JIT |
| `workload.node_jit_flips/rhizo/<vmm>` | rate | Write-or-execute pages made running by an instruction fetch in one cold run of Node.js with its JIT (each made writing by a write before: about twice as many faults in all), counted in a run of its own after the timed ones: what W^X costs the JIT, in faults |
| `workload.node_advice_bytes/rhizo/<vmm>` | bytes | What the kernel read, in one warm turn of `workload.node_warm_us` counted after the timed ones, to know whether memory the turn gave up (`MADV_DONTNEED`, by each thread that ends) is zero already (change `mark-zero-pages`); no baseline yet, so not gated |
| `workload.node_cell_bytes/rhizo/<vmm>` | bytes | Memory the VM has less once a first Node.js cell is warm: what it maps, its files' pages and what the kernel backs and it never touches included |
| `workload.node_copies_bytes/rhizo/<vmm>` | bytes | Memory ten copies of a warm Node.js template take, once each has answered and waits (`demo.js wait stay`) |
| `workload.bun_cold_us/rhizo/<vmm>` | timing | `workload.node_cold_us` for the same script compiled ahead of time by Bun 1.5.0 (`bun compile --trim`; change `add-bun-workload`), with the settings of its design D4, from a kernel with only that program embedded, in a VM of 1 GiB. Measured only on x86_64 with `RHIZO_BUN` set, which `bench.yml` does not; `--workload bun` measures it alone |
| `workload.bun_warm_us/rhizo/<vmm>` | timing | The same answer from a cell forked off that program frozen after its warm-up |
| `workload.bun_cell_bytes/rhizo/<vmm>` | bytes | `workload.node_cell_bytes` for the compiled program |
| `workload.bun_copies_bytes/rhizo/<vmm>` | bytes | `workload.node_copies_bytes` for the compiled program |
| `cell.switch_untagged_ns/rhizo/<vmm>` | timing | The same without tags (TLB flushed on every switch): the baseline the tags are measured against |
| `cell.switch_fp_ns/rhizo/<vmm>` | timing | The same between two `fp_regs` cells (`cells/c/fp_regs.c`, glibc) that hold values in every FP/SIMD register across each yield and check them: both run to their exit with 2000 yields each, minus the same run with none, over the 4000 switches. What switching FP/SIMD state costs a cell that uses it (change `lazy-fp-switch`) |
| `cell.switch_domains_ns/rhizo/<vmm>` | timing | `cell.switch_ns` with the two `yielder` cells in two domains while cells share the CPUs by weight (an `idle` cell placed under the first by `adopt` makes the host pick a domain, then a cell of it, by virtual time): what sharing by weight costs a switch (design D23 of `add-cell-hierarchy`, which breaks it down). Its `-icount` count is gated; with every cell a root of the default weight and no cap the host stays round robin and `cell.switch_ns` pays nothing |
| `cell.switch_1k_domains_ns/rhizo/<vmm>` | timing | `cell.switch_domains_ns` among 1,000 `yielder` cells, each a domain of its own (change `pick-domains-from-a-tree`). Its `-icount` count is gated |
| `cell.switch_same_domain_ns/rhizo/<vmm>` | timing | `cell.switch_ns` with the two `yielder` cells in one domain (the second is a fork of the first): a switch without the predictor barrier between domains, which `cell.switch_ns` includes on CPUs that have one (design D9 of `contain-speculation`). The fork's one-off work, its first writes among it, is spread over the switches: 12 instructions of 847 on x86_64 |
| `cell.switch_barrier_ns/rhizo/<vmm>` | timing | `cell.switch_ns` with that barrier on less the same with it off: what it adds to a change of domain on this CPU; about 0, noise, where the CPU offers no barrier, as in most nested VMs and on AArch64 |
| `cell.switch_same_pointer_ns/rhizo/<vmm>` | timing | `cell.switch_ns` between two cells with the same thread pointer, not 0, as copies of one template and two runs of one program have: on x86_64 the kernel then writes the FS base on every switch, since the other cell may have cleared it with nothing to see (change `cheaper-register-reset`). Shown, with no baseline yet |
| `cell.crowded_fork_us/rhizo/<vmm>` | timing | Forking an `idle` cell that holds a cell handle and a channel end while 4,000 grants it has nothing to do with exist (16 `idle` cells each holding 200 handles on the next and the ends of 400 channels between them, as many grants as the server load holds at 10,000 cells), median of 21: what a host operation on a cell costs among a full grant table, its own grants found by index (change `index-grants-per-cell`). Printed after the snapshot figures and before the language runtimes, so its `-icount` count reaches the AArch64 job |
| `cell.crowded_kill_us/rhizo/<vmm>` | timing | The same for killing that fork |
| `cell.crowded_suspend_us/rhizo/<vmm>` | timing | The same for suspending the cell |
| `cell.crowded_resume_us/rhizo/<vmm>` | timing | The same for resuming it lazily |
| `cell.crowded_end_us/rhizo/<vmm>` | timing | Among the same grants and the crowd's 800 endpoint sockets, killing an `idle` cell that holds one end of a channel to another `idle` cell, which holds a handle on it, median of 21: the handle revoked at its end, its sockets (none) found by index instead of a walk of every socket (`Net::grant_gone`, change `grant-gone-index`) |
| `cell.crowded_move_us/rhizo/<vmm>` | timing | The same for moving an `idle` child that holds a handle on a cell outside the crowd between two parents of its domain, median of 42: the move's handle check reads the moved cells' grants, not the table (change `grant-gone-index`) |
| `cell.promote_files_us/rhizo/<vmm>` | timing | The end of a parent whose two children, a cell with 8 MiB of files of its own and its fork, are promoted: the first takes copies of the files, median of 5 (change `copy-files-on-move`) |
| `sched.domain_share_pct/rhizo/<vmm>` | rate | One CPU stepping for 1 s through a domain of 16 spinning cells and a domain of one, with equal weights: the one cell's domain's share of the CPU time, in percent (50 is exact; round robin per cell would give 6). Reported, not gated |
| `cell.file_write_read_us/rhizo/<vmm>` | timing | The `filer` cell creating a file, writing 1 MiB in 64 KiB writes and reading it back, spawn to exit |
| `cell.fork_with_files_us/rhizo/<vmm>` | timing | Forking a cell (frozen as a template) that holds a 16 MiB file: the file blocks are shared, not copied |
| `cell.copy_rewrites_files_insns/rhizo/<vmm>-icount` | count | A copy of a cell, both with a memory limit, made, writing again the 4 MiB file it shares with its source, and ended (`count-inherited-memory` 3.1); no baseline yet, so not gated |
| `cell.fork_live_insns/rhizo/<vmm>-icount` | count | A copy of a cell that runs on, holds 1 MiB and has no memory limit; the other forks here copy a template; no baseline yet, so not gated |
| `cell.make_file_insns/rhizo/<vmm>-icount` | count | Making a file (`open` with `O_CREAT`) in the files of a cell that holds 3,000 in 60 directories, the mean of 16: what it takes may not grow with them |
| `cell.thread_end_insns/rhizo/<vmm>-icount` | count | A thread made, run and ended in a copy of a template whose zero pages are marked, on glibc's default stack of 8 MiB, which it gives up as it ends (`MADV_DONTNEED`); the mean of 8 (change `mark-zero-pages`); no baseline yet, so not gated |
| `cell.pipe_rtt_ns/rhizo/<vmm>` | timing | The `piper` cell writing one byte into a pipe and reading it back (two system calls), per round trip over 2000 |
| `cell.loopback_rtt_us/rhizo/<vmm>` | timing | The two threads of a `loopback pair` cell exchanging a 64-byte message over TCP on 127.0.0.1, per round trip over 200, counted from the moment its server thread waits in `accept` and the host wakes its client (each side blocks in `read`, wakes, and the other runs). Cells have no shared loopback network since `add-cell-hierarchy` (design D5): before it, the figure was two cells and included a switch between them |
| `cell.tcp_resume_us/rhizo/<vmm>` | timing | A `loopback pair PORT twice` cell suspended right after its client thread's first round trip with its server thread, both ends of the connection parked in the kernel: lazy resume until the client has made its second 64-byte round trip on the same connection and the cell exited (against `cell.resume_us` and `cell.loopback_rtt_us`; two cells before `add-cell-hierarchy`) |
| `cell.channel_rtt_us/rhizo/<vmm>` | timing | Two `handles` cells exchanging a 64-byte message over a channel the host made between them, per round trip over 200, counted from the moment the echoing cell waits for its first message and the host wakes the other, to the end of both (task 2.9 of `add-cell-hierarchy`: what replaced the two-cell `cell.loopback_rtt_us`, and must not be above it) |
| `cell.handle_pass_us/rhizo/<vmm>` | timing | `cell.channel_rtt_us` with a handle in each message: the sender's end of a second channel as `SCM_RIGHTS`, which the receiver takes and closes before it answers (the difference is the cost of a handle sent and received) |
| `cell.handle_pass_policed_us/rhizo/<vmm>` | timing | `cell.handle_pass_us` with a third cell, connected to neither, whose egress and ceiling are `Full`. With no cell sending anywhere, or every ceiling `Full`, the exposure check returns at once (design D10 of `park-idle-cells`), which `cell.handle_pass_us` takes. Here it walks the connected cells, as a tree that sets policies does |
| `cell.channel_rtt_input_us/rhizo/<vmm>` | timing | `cell.channel_rtt_us` while the first cell's standard input is full with a line more waiting for room, and 1,000 cells sleep. Each change of a socket looks at the cells that input waits for; one that runs is not in the scheduler, and is not looked for among those asleep |
| `cell.revoke_us/rhizo/<vmm>` | timing | The host revoking a cell's grant on its end of a channel after the cell passed that end 100 times to another, which keeps the 100 grants derived from it: the derivation subtree removed and every socket of it reset (median of 5) |
| `cell.grant_us/rhizo/<vmm>` | timing | The host granting a cell a handle with the message right on another cell of the same domain of 64 (a root and 63 `idle` children): the grant, its exposure check and its `/run/rhizo/cell/` entry (each grant revoked untimed) |
| `cell.view_grant_us/rhizo/<vmm>` | timing | The host granting an `idle` cell a snapshot view of another `idle` cell's directory of 16 files of 1 MiB, mounted read-only: the exposure check, the copy-on-write copy of the subtree (its blocks shared, not copied) and the mount (each receiver killed untimed; task 3.5 of `add-cell-hierarchy`, design D11). Printed before the language runtimes, so its `-icount` count reaches the AArch64 job, as do the three below |
| `cell.view_read_us/rhizo/<vmm>` | timing | A `viewer read` cell, woken by the host, reading a 1 MiB file to its end in 64 KiB reads through a read-only live view of another cell's directory, and exiting: what the volume's lock costs every read |
| `cell.own_read_us/rhizo/<vmm>` | timing | The same read from the cell's own files, what `cell.view_read_us` is measured against |
| `cell.view_end_us/rhizo/<vmm>` | timing | The host revoking the grant of a live view's owner that has 100 forks, with 1,000 files in the directory: each cell left with its own copy, its tables still shared until a change (median of 5; change `keep-owned-copies`) |
| `cell.exposure_check_us/rhizo/<vmm>` | timing | The grant table alone, no cell running: the host giving the last worker of a tree of managers six deep (1,000 cells with egress and ceiling `none` under a root with network, each with a channel to its manager) its end of that channel, the shape of design D10 of `park-idle-cells` nearest the exposure check's bound of work; each grant revoked untimed. The kernel also prints the check's units of work (`rhizo-exposure units=`): the quotient is the cost of a unit, against `CHECK_WORK_MAX`. Printed after every figure the instruction counts gate, which it would move, so the AArch64 run does not reach it |
| `cell.child_spawn_us/rhizo/<vmm>` | timing | An `asker child` cell, woken by the host, forking a child of 8 MiB through its kernel endpoint, to the child's exit: the request, the copy entering the tree with the parent's control handle on it, and the child's run (task 4.4 of `add-cell-hierarchy`, design D10). Measured against `control.fork_us`, the host's fork through the control protocol. Printed before the language runtimes, so its `-icount` count reaches the AArch64 job |
| `net.tcp_rtt_us/rhizo/<vmm>` | timing | A `loopback` cell exchanging a 64-byte message with a TCP echo server on the host through the virtio-net card (virtio-mmio on `microvm` and Firecracker, virtio-pci on `q35` and Cloud Hypervisor; QEMU user network, Firecracker and Cloud Hypervisor on a tap device each), per round trip over 100, with egress `full` (the echo server carved out of the deny floor for test and bench kernels). Skipped, with the reason, without password-less `sudo` for a tap device |
| `net.tcp_rtt_rules_us/rhizo/<vmm>` | timing | `net.tcp_rtt_us` with an egress policy of 16 rules that allows the echo server by its last (design D7 of `add-cell-hierarchy`: a connection is checked once, when made), next to the figure without |
| `net.tcp_rtt_budget_us/rhizo/<vmm>` | timing | `net.tcp_rtt_us` with a network budget of 1 GiB/s and 16 connections that never binds (design D8 of `add-budgets-v2`: the card path of a budgeted cell charges its bucket), next to the figure without |
| `accel.token_rtt_us/rhizo/<vmm>` | timing | One generated token through a cell's accelerator handle (task 1.6 of `add-accelerators`, design D13): the `accel bench` cell writes a turn of one token, max 1, to `/run/rhizo/accel/<label>` and reads the token back, timed by the cell with `clock_gettime`; the kernel takes the turn, sends it to the fake broker `xtask` starts on the host (`rhizo accel serve --engine fake`, `accel=`) through the network card, and answers it. Robust figure over 200 turns on one session. Skipped, with the reason, where the VMM has no broker (Firecracker and Cloud Hypervisor without a tap device). Timed runs only: the round trip through the host is not a count of instructions |
| `accel.session_open_us/rhizo/<vmm>` | timing | Opening a second session on the same handle (the first is held, so the kernel's connection to the broker stays up) until it answers a first, empty turn (max 0, no tokens): the kernel opens a session at the broker at its first turn, so this is the broker's `Open` then an empty `Generate`. Robust figure over 50 sessions, each closed untimed |
| `accel.token_rtt_us/direct/host`, `accel.session_open_us/direct/host` | timing | The same exchanges with the same broker called directly from the host over its loopback (`xtask`, frames of `rhizo-accel`, a `TCP_NODELAY` connection), timed the same way: the reference the Rhizo figures are measured against, their difference being the overhead of Rhizo's path (the VMM's network, the card, the kernel and the cell's endpoint) |
| `accel.session_fork_us/rhizo/<vmm>` | timing | Forking a cell with one session of 8,192 tokens (task 2.6 of `add-accelerators`, design D13): an `accel long` cell sends its context as two turns of 4,096 tokens to the fake broker, and the kernel forks it into one copy, timed from the fork until the broker made the copy's session (its `Fork`, nothing prefilled) and nothing is owed. One fork per boot. Skipped, with the reason, where the VMM has no broker. Timed runs only |
| `accel.kv_restore_ms_per_gib/rhizo/<vmm>` | timing | The same cell suspended (its session's KV exported by the broker into the snapshot's pages), exported to bytes, loaded from them and resumed with its handle bound as `rhizo load --bind-accel` does: the time from the resume until the broker took the KV blocks (`Import`), per GiB of the KV pages, a tier-1 to tier-0 restore. The fake's KV of 8,192 tokens is small, so the figure is dominated by the round trips |
| `accel.resume_prefill_tokens` | deterministic | Tokens the broker computed again to put that loaded session back: 0 when the KV the snapshot kept was imported (design D13: it must be 0 on a broker of the same model). The most any VMM counted; skipped where no VMM has a broker. Timed runs only, with the accelerator figures |
| `accel.kv_shared_bytes` | deterministic | Host memory of the KV of ten suspended forks of one session (task 2.3 of `add-accelerators`, design D7 and D13): an `accel long` cell (8,192 tokens on the fake) is forked into ten cells of its domain in all, and each is suspended, its session's KV exported by the broker into the snapshot's pages; the bytes of the KV frames the ten snapshots refer to, each frame counted once (one copy's KV when the kernel shares the blocks within the domain; the bytes ten unshared copies would hold are printed beside it). The most any VMM counted; skipped, with the reason, where no VMM has a broker. Timed runs only, with the accelerator figures |
| `accel.api_cache_writes` | deterministic | Provider cache writes for ten forks on a hosted model (task 3.3 of `add-accelerators`, design D13; 1 when the shared prefix is written once): an `accel hosted` cell sends a long prompt that asks for no tokens to the hosted model `xtask`'s broker serves on a fake API server with a provider's prefix cache (`rhizo accel serve --engine api`), is forked into ten copies, and each copy sends a turn; the kernel then asks the fake API for its count of writes of the requests about that cell's prompt (`GET /counts?containing=HEX`), as the in-kernel `ten_forks_one_cache_write` does. The most any VMM counted; skipped, with the reason, where no VMM has a broker. Timed runs only, with the accelerator figures |
| `cell.report_insns/rhizo/<vmm>-icount` | instructions | The work of one report of free blocks without the device (the icount runs have none): 8 large pages freed, then 8 blocks taken out of the allocator and given back (`balloon::report_work`); leaves out the queue and the device's exit (task 3.2 of `park-idle-cells`) |
| `density.returned_bytes/rhizo/<vmm>` | bytes | Memory given back to the host: the drop in the VMM process's proportional set size from 1,000 idle forks live to once they ended and every free block was reported, every free block reported before they were forked; higher is better. Last in the first pass, with a balloon device only; `xtask` says when the drop passes what the forks took (task 3.2 of `park-idle-cells`) |
| `density.busy_backed_bytes/rhizo/<vmm>` | bytes | Memory a busy VM keeps backed after a burst: the growth of the VMM process's proportional set size from before 1,000 idle forks to 10 s after they ended, while a `ballast` cell takes and gives back 8 MiB every 50 ms throughout, so no CPU idles for a period; lower is better. With a balloon device only, last but one in the first pass (design D3 of `report-what-stays-free`) |
| `net.egress_check_insns/rhizo/<vmm>-icount` | instructions | One egress check, as an outside `connect` makes it: the deny floor, then a policy of 16 rules allowing the destination by its last (`rhizo_net::Net::allows`, 10,000 checks), counted under `-icount` only |
| `net.egress_opened_insns/rhizo/<vmm>-icount` | instructions | One egress check of a destination the deny floor holds and the cell's one rule opens for it (change `floor-openings-per-cell`): an agent's way to its model |
| `net.budget_check_insns/rhizo/<vmm>-icount` | instructions | One charge of a budgeted bucket, as a write through the card makes it: the tokens left looked up, then 64 bytes taken, in a table of 16 budgeted networks (`rhizo_net::Net::tokens` and `charge`, 10,000 charges), counted under `-icount` only |
| `net.narrow_500_insns/rhizo/<vmm>-icount`, `net.narrow_4000_insns/rhizo/<vmm>-icount` | instructions | The egress policies of 500 and of 4,000 networks narrowed at once, each with a policy of its own (design D3 of `share-narrowed-policies`): eight times the networks take about eight times the instructions |
| `volume.fsync_busy_us/rhizo/<vmm>` | timing | A 4 KiB write, its `fsync`, a read and a sleep of up to 0.2 ms beside a cell that never stops, on one CPU: the mean of 40 (task 3.4c of `add-volumes`). Only in VMs with a network card and a disk; the slices beside it are most of it |
| `accel.look_insns/rhizo/<vmm>-icount` | instructions | One look at 512 open accelerator sessions with nothing to do, the mean of 100: what each poll of the card pays for them, less the connection to the broker (`Link::sweep` and `Link::pump`); may not grow with the square of the sessions |
| `volume.write_mib_s/rhizo/<vmm>`, `volume.read_mib_s/rhizo/<vmm>` | timing, higher is better | A cell writing a file of 64 MiB into its volume in calls of 100 KiB, up to the end of one `fsync`, then reading it in order (task 5.1 of `add-volumes`). The volume may hold 1 GiB and keeps 8 MiB in memory; the disk is a sparse file of the runner. Only in VMs with a network card and a disk, as the four below |
| `volume.read_us/rhizo/<vmm>`, `volume.fsync_us/rhizo/<vmm>` | timing | On that file, nothing beside the cell: a `pread` of 4 KiB that the kernel does not hold, the mean of 256 far apart; and a 4 KiB write with its `fsync`, the mean of 256 |
| `volume.attach_ms/rhizo/<vmm>` | timing | Attaching that volume again, 8,192 empty files in it too: its tree read from the disk |
| `volume.grow_ms/rhizo/<vmm>`, `volume.grow_hold_us/rhizo/<vmm>`, `volume.grow_hold_large_us/rhizo/<vmm>` | timing | That volume grown from 1 to 10 GiB while attached (change `grow-volumes`): memory set aside, the store's table written and flushed, the limits raised; how much of it cells would wait for the volume's lock, which is to stay under 100 us, the freeing of the old bitmaps counted too; and the same wait as it grows on from 10 to 12 GiB, as it goes with the size the volume had. Not gated |
| `volume.load_us/rhizo/<vmm>` | timing | That cell loaded from bytes with the volume bound, which is attached already: the bytes checked, the cell resumed |
| `volume.dataset_copy_bytes/rhizo/<vmm>` | size | Memory a copy of a template takes more for the volume of 1 GiB the template holds, read-only: 100 copies asleep, each having read and checked its hundredth of the file, against 100 of the same program that read as much of `/dev/zero` (task 5.4 of `add-volumes`, `--workload dataset`). Frames taken, kernel heap pages included; the run fails at 64 KiB. A VM of its own of 512 MiB, one boot on the first VMM there is, as it writes 1.5 GiB; skipped with less than 2 GiB free |
| `volume.dataset_copy_us/rhizo/<vmm>`, `volume.dataset_plain_copy_us/rhizo/<vmm>` | timing | Making one of those copies, with the volume and without: medians of 100 |
| `volume.dataset_read_mib_s/rhizo/<vmm>` | timing, higher is better | The 100 copies reading and checking the 1 GiB between them, on one CPU |
| `volume.write_cached_mib_s/rhizo/<vmm>`, `volume.write_small_cache_mib_s/rhizo/<vmm>` | timing, higher is better | In that VM, 256 MiB written in order with an `fsync` at the end, into a volume that keeps 96 MiB in memory, and 8 MiB |
| `volume.hit_insns/rhizo/<vmm>-icount` | instructions | A `pread` of 4 KiB the kernel holds, the mean of 1,000, with the cell's wake-up and end among them |
| `volume.poll_insns/rhizo/<vmm>-icount` | instructions | One poll of the disk by the boot CPU while one of 31 attached volumes commits and the other 30 are idle, the mean of 1,000 with the disk's answers held (task 3.4b of `add-volumes`): what whatever cell that CPU runs pays for volumes |
| `volume.revoke_copies_insns/rhizo/<vmm>-icount` | instructions | The host revoking a cell's grant on a volume when the cell has 500 suspended copies, each with two files open on it (task 3.4b of `add-volumes`): one turn with interrupts masked |
| `volume.suspend_copies_insns/rhizo/<vmm>-icount` | instructions | Suspending the last of 1,000 copies like those: what it takes may not grow with the files the others have open on the volume (issue #621) |
| `volume.remove_open_insns/rhizo/<vmm>-icount` | instructions | Removing a directory from a volume on which 1,000 files are open, the mean of 16: what it takes may not grow with them (issue #650) |
| `cell.idle_bytes` | deterministic | Memory each of 1000 idle cells costs (forks of a template of `idle`, each run into its sleep): what "thousands of mostly idle cells per node" costs |
| `cell.suspended_bytes` | deterministic | Snapshot size of one idle cell |
| `cell.thread_create_us/rhizo/<vmm>` | timing | A thread of the `threads` cell creating a thread (raw `clone`, as `pthread_create` does) that exits at once, and joining it (futex wait on its clear-tid word); measured by the cell with `clock_gettime`, robust figure over 105 runs |
| `cell.parallel_us/rhizo/<vmm>` | timing | With 4 vCPUs: sixteen CPU-bound cells (`spin 5`, four per CPU) run on every CPU, wall time per cell (`bench-cell` booted with 4 vCPUs) |
| `cell.parallel_sets_us/rhizo/<vmm>` | timing | The same batch with exclusive CPU sets (design D17 of `add-cell-hierarchy`): the four cells of each CPU from 2 on are a domain with that CPU as its set (a root and three copies), the other eight run on CPUs 0 and 1. What sets cost a burst: no work is stolen across a set's edge |
| `sched.due_together_us/rhizo/<vmm>` | timing | With 4 vCPUs: four cells sleep until the same moment and then keep a CPU for 2 ms each; from that moment until the last has done its work, the median over 20 moments (change `wake-idle-cpus`). A little over 2,000 when each gets a CPU at once, 4,000 when some wait for another to stop |
| `covert.cpu_bps/rhizo/<vmm>` | rate, never gated | With 4 vCPUs: a CPU-contention channel between two domains (design D12 of `add-cell-hierarchy`), both on the boot CPU. `colluder bits` spins through a 40 ms period (four slices) for a 1 and sleeps through it for a 0, `colluder count` counts its loops per period and takes those below the median of the nine around it for 1s; the capacity of what it decoded over 100 bits, `(1 - H(p))` bits per period with `p` the share of wrong bits (25 is every bit right). Published in `docs/security.md`; `covert.` metrics are never gated, whatever the baseline holds |
| `covert.cpu_sets_bps/rhizo/<vmm>` | rate, never gated | The same channel with an exclusive set of one CPU each (CPUs 2 and 3): what is left is noise, unless the host shares the vCPUs' cores |
| `cell.scaling_pct/rhizo/<vmm>` | timing | That batch's time on every CPU, times the number of CPUs, over its time stepping on one CPU, in percent: 100 is perfect scaling (lower is better) |
| `cell.ipi_wake_us/rhizo/<vmm>` | timing | Handing work to an idle CPU: post it, wake the CPU with an inter-processor interrupt, see it done (robust figure over 105) |
| `cell.thread_scaling_pct/rhizo/<vmm>` | timing | With 4 vCPUs: `parsum` summing 24 million rounds with 4 threads of one cell, times 4, over the same sum with 1 thread, in percent (each the time the cell reports, median of 3): 100 is perfect scaling (lower is better) |
| `cell.shootdown_us/rhizo/<vmm>` | timing | With 4 vCPUs: one `munmap` of a written page by a thread of the `shootdown` cell while its three other threads run on the other CPUs, median of 200 (x86_64: interrupts the other CPUs and waits until they left the cell's code; AArch64: broadcast invalidation, no interrupt) |
| `cell.syscall_scaling_pct/rhizo/<vmm>` | rate | With 4 vCPUs: four `piper` cells per CPU (each writes and reads a byte through its pipe 20,000 times) run on every CPU, times the number of CPUs, over their time on one CPU after the other, in percent: 100 is perfect scaling, 400 means the calls took turns. Calls that use no socket take no global lock (change `split-sockets-lock`) |
| `cell.futex_wake_ns/rhizo/<vmm>` | timing | One futex hand-off between two threads of a cell (wake the other, wait; the other runs): half a ping-pong round trip, best of five rounds of 200 |
| `signal.raise_us/rhizo/<vmm>` | timing | `raise(SIGUSR1)` in a glibc cell, to the return of its handler through `rt_sigreturn`: 1000 of them, from the host's signal that starts them to the cell's exit (robust figure over 15; change `add-signals`) |
| `signal.rtt_us/rhizo/<vmm>` | timing | Two cells that signal each other through a cell handle from their handlers, per round trip: 200 of them, from the host's signal that starts them to the exit of both (robust figure over 15) |
| `signal.alarm_late_us/rhizo/<vmm>` | timing | How long after a timer of 1 ms (`setitimer`) is due the handler of `SIGALRM` runs, the cell in `sigsuspend`, by the cell's clock: the median of 100 |
| `proc.exec_us/rhizo/<vmm>` | timing | `execve` of a static glibc program (`replace`) that starts itself again in its own place from its file, each until it does it again, its start-up included: 10 of them in one cell (robust figure over 5; change `add-cell-processes`) |
| `cell.timer_error_us/rhizo/<vmm>` | timing | With 4 vCPUs: a 10 ms wait on a secondary CPU's own timer (as an idle CPU waits), the median of five per CPU, its distance from 10 ms by the counter, the worst CPU's (change `fix-secondary-cpu-timer`: x86_64 secondary CPUs once woke after about 1.3 ms) |
| `cell.host_op_stall_us/rhizo/<vmm>` | timing | With 4 vCPUs: while `progress` and a spinning cell run, the host forks the spinner, kills the child, suspends and resumes the spinner from the run's stop condition; the longest time `progress` went without running, from just before the operations until it has counted again after them, median of 21 rounds (change `host-ops-per-cell`: only the CPUs running the cell operated on stop) |
| `cell.host_op_stall_stopped_us/rhizo/<vmm>` | timing | The same with each round between runs, every CPU stopped and started again: how host operations stalled every cell before change `host-ops-per-cell`, for comparison |
| `cell.syscall_ns/rhizo/<vmm>` | timing | One system call round trip: `yielder getpid 20000` run to its exit minus `yielder getpid 0`, per call (robust figure), in the kernel's default mode (KPTI only on CPUs open to Meltdown) |
| `cell.syscall_kpti_ns/rhizo/<vmm>` | timing | The same with KPTI forced on (spec `isolation`): two CR3 switches per call |
| `cell.switch_kpti_ns/rhizo/<vmm>` | timing | `cell.switch_ns` with KPTI forced on |
| `cell.run_kpti_us/rhizo/<vmm>` | timing | `cell.run_us` with KPTI forced on |
| `cell.cow_fault_ns/rhizo/<vmm>` | timing | The kernel's side of one copy-on-write fault of a 4 KiB page (frame, copy, entry, TLB flush; the trap itself is about `cell.syscall_ns`), accounted alone (`profile` build) while a fork of a cell holding 1 MiB writes every page, taken a second time in the same boot: the pages are in the CPU's caches. Figures from before change `settle-cow-fault` are the first taking and do not compare |
| `cell.cow_fault_first_ns/rhizo/<vmm>` | timing, not gated | The same as the first taking of its boot (before change `settle-cow-fault` this was `cell.cow_fault_ns`): the pages come from memory, so it moves with the machine's caches from boot to boot |
| `<metric>_insns/rhizo/<vmm>-icount` | instructions | Every timed figure above, and every breakdown, counted in retired instructions under QEMU with `-icount` (see below) |
| `<metric>_insns/rhizo/<vmm>`, `<metric>_cycles/rhizo/<vmm>` | counts | Every single-CPU timed figure counted by the guest's PMU in retired instructions and core cycles, where the guest has one (see below) |
| `breakdown.<workload>.<part>_us/rhizo/<vmm>` | timing, not gated | Where a workload's time goes (see below) |
| `lock.<name>_waits/rhizo/<vmm>` | count, not gated | During the four-CPU breakdown: acquisitions that found the lock held by another CPU, for `frames` (frame allocator), `heap`, `refs` (frame reference counts), `sharing` (memory shared by forks), `net` (sockets), `sched` (run queues) |
| `control.roundtrip_us/rhizo/<vmm>` | timing | The control plane (spec `control-plane`): a `list` request from the host to a control kernel and its reply back, as the host times it (the frame over the VM's vsock where it has one, else over the serial line, both ways; the kernel's look at its channel; the reply read back; change `control-over-vsock`). Median of 200 in a row on one boot, 1 CPU, 128 MiB. On Cloud Hypervisor 0.2 to 6.3 % of the round trips take 1.4 to 2 ms more, by runner class (0.2 % on `intel-xeon-6975p-c`, 5.6 % on 6973P-C, 6.3 % on 8370C, 1 to 1.8 % on the others measured): its vsock thread waits for a CPU while the vCPU runs on the same core, which core scheduling keeps the two from sharing. That is what separates VMs on a core, and it stays |
| `control.run_us/rhizo/<vmm>` | timing | On the same boot, as the host times them: `run` of the `idle` cell (the reply comes once it is created) |
| `control.suspend_us/rhizo/<vmm>` | timing | `suspend` of that cell (snapshot kept in the kernel) |
| `control.resume_us/rhizo/<vmm>` | timing | `resume` of it (lazy: pages come back on first touch) |
| `control.fork_us/rhizo/<vmm>` | timing | `fork` of it into one cell |
| `control.kill_us/rhizo/<vmm>` | timing | `kill` of it. Each of these five over 20 rounds; each reply also carries the kernel's own time for the operation, which `rhizo` prints next to the round trip |
| `control.spawn_to_first_output_us/rhizo/<vmm>` | timing | The end-to-end control path (change `measure-control-path`): on the same boot, from writing a `run` of `hello` until the host reads the first byte the cell printed (the `run` reply, then an `output` request, the cell's output back on the control channel). Median of 20 |
| `control.fork_to_first_output_us/rhizo/<vmm>` | timing | The same from a `fork` of a `sleeper` frozen as a template in its sleep: the child wakes at once and prints `woken`. Median of 20 |
| `breakdown.control.<start>_reply_us`, `_kernel_us`, `_watch_us` | timing, not gated | For `spawn` and `fork`: the start request's round trip, the kernel's own time for it (in the reply), and from the `output` request to the first output |
| `breakdown.control.roundtrip_kernel_us/rhizo/<vmm>` | timing, not gated | The kernel's own time for a `list` (the rest of `control.roundtrip_us` is the host, the VMM and the channel) |
| `breakdown.control.serial_in_ns_per_byte`, `serial_out_ns_per_byte` | timing, not gated | What one byte costs on the control channel (vsock where the VM has one, the serial line otherwise) into and out of the VM: requests the kernel refuses at once, a `write-file` of 1 KiB (bytes in) and a `run` of an executable with a 1 KiB name the refusal repeats (in and out), against a `list`; medians of 20 |
| `control.published_rtt_us/rhizo/<vmm>` | timing | A connection to a cell's port (change `publish-ports`, design D9), on a VM whose control channel is vsock, as the host times its frames, without the server of `rhizo up`: connect, 100 bytes to a cell that echoes, and the answer (median of 50) |
| `control.published_down_mib_s/rhizo/<vmm>`, `control.published_up_mib_s/rhizo/<vmm>` | timing, higher is better | 64 MiB from a cell over such a connection, and to a cell that reads them (median of 3 each) |
| `control.loud_port_wait_us/rhizo/<vmm>` | timing | The longest a cell that computes for a second waits for the CPU beside a connection its cell sends on without pause |
| `control.busy_host_wait_us/rhizo/<vmm>`, `control.busy_scope_wait_us/rhizo/<vmm>` | timing, not gated | The longest a cell that computes for a second waits for the CPU while 64 `list` requests are always on their way: from the host itself, and from a client of `rhizo scope` whose subtree the cell is outside of, through `rhizo up` in a VM of its own (median of 5 each; change `requests-leave-the-cpu`) |
| `breakdown.control.idle_roundtrip_us/rhizo/<vmm>` | timing, not gated | A `list` after 300 ms of quiet, when the kernel looks at its channel every 2 ms instead of every 50 µs (median of 10). `--workload control` measures every `control.` figure alone |
| `chat.turn_us/rhizo/<vmm>` | timing | The Rhizo side of one interactive turn (change `add-interactive-chat`): on the same boot, when CPython is built, the chat agent (`cells/python/agent_chat.py`) against the host's fake model with no delay; each turn timed by the host from writing the `input` request (one line) to the VMM's standard input until it reads the agent's end-of-turn line back, less the time the agent waited for the model (its requests sent until their answers were read). What is left: the request on the control channel, waking the agent's read, CPython's work (JSON, one `run_python` snippet, printing), the answer's output and the channel back. 20 turns a boot; `rhizo chat` prints the same split after every turn. Median of all turns of three boots, one of them in the VM of the other figures; the gate compares the lowest boot's median ("Figures with two levels") |
| `breakdown.chat.channel_us`, `agent_us` | timing, not gated | Each `chat.turn_us` turn split in two, medians of the first boot's 20 turns: the host's time less the time the agent reports for the turn (the control channel both ways and waking the agent), and the agent's time less its wait for the model (its own work). On Cloud Hypervisor some boots have every second turn 1.4 ms slower, all of it in `channel_us` ("Figures with two levels") |
| `chat.static_turn_us/rhizo/<vmm>` | timing | `chat.turn_us` for the static chat agent (`cells/chat`, the default of `rhizo chat`; task 5.1 of `add-cell-modules`) with the module policy and limits `rhizo chat` gives it, on the same boot after module `python` was loaded as `rhizo chat` loads it (the kernel's CPython serving `repl:python`, frozen at `warm`): the same turns, byte for byte the same requests; its first turn's snippet adds module `python`, the others reuse it |
| `snapshot.save_us/rhizo/<vmm>` | timing | Snapshot files (change `snapshots-on-disk`), QEMU VMMs only, when CPython is built, not gated: the chat agent frozen into a template after one turn, saved (`save` request: the kernel sends the file over TCP through the network card to a listener of the host), timed by the host from the request to its reply, sent once the host has every byte; one run |
| `snapshot.file_bytes/rhizo/<vmm>` | size | The size of that file in bytes: the template's pages (the interpreter image's included), files and sockets, and the checksum |
| `snapshot.load_us/rhizo/<vmm>` | timing | That file loaded as a template into a freshly booted VM (`load`: the kernel fetches it over TCP, validates it and restores the template eagerly), timed by the host from the request to its reply (design D2 of `snapshots-on-disk`) |
| `snapshot.loaded_answer_us/rhizo/<vmm>` | timing | On that fresh VM, from a `fork` of the loaded template to its first answer read back (one `input` line, the fake model with no delay) |
| `snapshot.cold_answer_us/rhizo/<vmm>` | timing | On the same VM, from a `run` of a new chat agent to its first answer read back: what `snapshot.loaded_answer_us` saves |
| `chat.static_bytes/rhizo/<vmm>` | size | The static chat agent frozen once ready and saved, as `snapshot.file_bytes` saves the CPython one after a turn: the size of its file in bytes, what a chat that never runs a snippet holds (QEMU VMMs only, when CPython is built) |

The kernel keeps the executables it spawned loaded (spec `cells`): from the
second spawn of an executable on, a cell starts on a copy of its loaded
segments (own tables and writable pages, shared read-only pages) instead of
loading the file again. The figures started from the executable
(`cell.spawn_us`, `cell.run_us`, the `workload.*cold_us` metrics) measure
that, as the Linux processes they are compared with start from an
executable in the page cache.

## Reference workloads

Two workloads run the kernel the way its two markets will
(`docs/vision.md`, change `add-reference-workloads`). `cargo xtask bench`
runs both on every VMM after the cell figures; `--workload laptop` or
`--workload server` runs one alone (`--workload dataset` the third, below), `--soak` the long versions (the weekly
`soak` job), `--cells N` changes the server's target and `--llm-delay-ms N`
the fake model's delay (0 by default, so a turn measures Rhizo).

**Laptop** (B2C, 2 vCPUs, 512 MiB): an `agent` template (1 MiB of history
warmed up), 50 agents opened from it, 45 of them suspended; agents ask a
fake model server on the host (`xtask`, plain HTTP through the network
card). There is no virtio-fs or vsock yet, so the shared folder is a file
(`/shared/notes.txt`, 64 KiB) seeded into the template's files at boot and
shared copy-on-write by the agents, not with the host; a user's message is
the host waking the agent (`Host::wake`). Skipped, with the reason, where
the VMM has no network card.

| Metric | Kind | Meaning |
|---|---|---|
| `laptop.open_us/rhizo/<vmm>` | timing | Opening an agent: fork from the template until it opened its session (wrote its history file, printed `open`) |
| `laptop.suspend_us/rhizo/<vmm>` | timing | Suspending an open agent into a snapshot |
| `laptop.resume_us/rhizo/<vmm>` | timing | Lazy resume of a suspended agent until it can run |
| `workload.agent_turn_us/rhizo/<vmm>` | timing | One turn of a live agent: woken by its user, HTTP request to the model, answer, tool action (history appended, shared notes read and checked) |
| `laptop.resume_turn_us/rhizo/<vmm>` | timing | The same turn right after a lazy resume (its pages come back as it touches them) |
| `laptop.memory_bytes/rhizo/<vmm>` | size | Memory the template and the 50 agents take (45 snapshots in the kernel heap included) |
| `laptop.idle_wakeups_per_s/rhizo/<vmm>` | rate | While every agent waits (2 s, 60 s in the soak): returns of the guest's CPUs from waiting for an interrupt, per second. Idle CPUs have no tick, and only one of them programs its timer, for the earliest deadline (change `add-tickless-idle`); what still wakes them is that deadline, work handed over by another CPU, and the boot CPU polling the network card while a cell waits on a descriptor |
| `laptop.idle_host_cpu_pct/rhizo/<vmm>` | rate | Over the same window, read on the host: the VMM process's CPU time (all threads, `/proc/PID/task/*/schedstat`) over wall time, in percent of one CPU |
| `breakdown.laptop.<phase>_slow_turns`, `_max_us`, `_wait_late_max_us` | not gated | For the turns (`turn`) and the resumed turns (`resume_turn`) of a boot: how many took over 1 ms, the longest, and the longest a timed wait of any CPU ended after its deadline during them (change `steady-workload-timings`: on Cloud Hypervisor a boot now and then has a whole phase of turns at 1.5 or 2 ms; late waits point at the guest's wake-ups, waits on time at frames that come late) |

**Server** (B2B, 1 vCPU, 1 GiB): up to 10,000 cells forked from four
`worker` templates, in groups of ten: 4 computing (2,000 xorshift rounds),
2 writing and reading back 4 KiB of a file, and 2 pairs of cells, a `ping`
and an `echo` worker joined by a channel the host grants them, exchanging
64-byte messages (cells share no loopback network, design D5 of
`add-cell-hierarchy`: before task 2.8a of that change, 6 computing and
each pair the two threads of one cell over loopback TCP; before task 1.4a,
each pair two cells sharing one listener). Each runs one operation every 200 ms for
3 s (600 s in the soak): 50,000 operations per second offered at 10,000
cells. Every 10 ms the host suspends and lazily resumes the next worker
(its channel stays open) and forks a computing one, killing the
previous child. With several
CPUs every host operation would stop them all (a run ends to make one), so
the workload uses one vCPU. Then the out-of-memory push: idle cells forked
until the kernel refuses one; spawn, fork and eager resume must be
refused, `hog` must get `ENOMEM`, nothing may panic and every byte must
come back, or the benchmark fails.

| Metric | Kind | Meaning |
|---|---|---|
| `density.cells/rhizo/<vmm>` | deterministic, higher is better | Workers made: the target, or fewer when memory keeps less than 32 MiB of headroom (`limit=` in the `rhizo-server` line says which) |
| `density.ops_per_s/rhizo/<vmm>` | rate, higher is better | Operations of the workers that exited with 0, over the load's wall time |
| `density.cell_bytes/rhizo/<vmm>` | size | Most memory in use during the load, per cell (pages, tables, files, sockets, kernel record) |
| `density.sched_p50_us`, `_p99_us`, `_p999_us` | timing | Scheduling latency: a cell joined a run queue (preempted, yielded, new, or its deadline passed) until it runs; counted from the first moment of the load at which no cell runs (below) |
| `density.wake_p50_us`, `density.wake_p99_us`, `_p999_us` | timing | Wake-up latency: its event (deadline, or a socket change made by another cell's system call or by the kernel, as when a cell ends) until it runs; counted from the same moment |
| `density.syscall_p50_ns`, `_p99_ns`, `_p999_ns` | timing | Time in the system-call handler, locks included |
| `density.wasted_wakeups_pct/rhizo/<vmm>` | rate | Of the cells a socket change woke from waiting on descriptors, the share whose next system call waited again: a wake-up that found nothing (each socket wakes only the cells waiting on it, change `add-socket-wait-queues`) |
| `density.suspend_us/rhizo/<vmm>` | timing | Median, over the load, of the host suspending a worker with every worker live: each finds its cell by identifier among the others (sleepers through their hints, change `heap-caches-cell-index`) |
| `density.fork_us/rhizo/<vmm>` | timing | The same for forking a computing worker |
| `density.kill_us/rhizo/<vmm>` | timing | The same for killing the previous fork |
| `density.oom_cells/rhizo/<vmm>` | count, higher is better | Idle cells memory held before the kernel refused one |
| `density.oom_heap_kept_bytes/rhizo/<vmm>` | size | Once every cell of the out-of-memory push ended: what the kernel heap still holds beyond what it held before, in free blocks of pages it has not given back (change `add-heap-trim`) |

In the `ci` environment (from two CI runs that agreed within the
threshold) every workload metric is gated except these, recorded but
listed under `ungated.ci`: `laptop.idle_host_cpu_pct` (the host's
own load on a shared runner), the p99.9 latencies (`*_p999_*`: a
handful of samples per run) and `density.wasted_wakeups_pct` (near 0,
where a relative threshold means nothing; the in-kernel test
`only_the_cells_waiting_on_a_socket_wake` requires none).
`accel.session_open_us` is listed there too (task 1.6 of
`add-accelerators`, decided by the coordinator). It includes the broker's
`Open` on the host, and one of three runs on `amd-epyc-7763` took 2.1 times
its median on every VMM. `accel.token_rtt_us` is gated: its `ci` defaults
are the medians of four main runs on `intel-xeon-6975p-c`, and each class
with entries of its own has its own medians.
The timings of the 64 MiB file in a volume (task 5.2 of `add-volumes`)
have the medians of main's runs on `intel-xeon-6975p-c` as their defaults,
with three exceptions. `volume.write_mib_s` has the medians of three slower
runner classes, whose disks write at a quarter of the speed, and both known
classes hold their own. `amd-epyc-7763` holds its own `volume.fsync_us`,
twice as slow there. On Cloud Hypervisor, `volume.read_us` and
`volume.attach_ms` fall in one of two bands from run to run, and the
default is the slow one. `volume.grow_*` and `volume.dataset_*` have too few
runs on one class for a baseline yet, as have `volume.write_cached_mib_s`
and `volume.write_small_cache_mib_s`.
`volume.load_us` rose slowly over the six runs its defaults come from,
52087707124 to 52210029097: 77.1, 76.9, 78.4, 80.0, 80.1 and 81.5 us,
geometric means over the VMMs. The rise has no known cause, so the defaults
are the medians of all six and not the last figures.
`density.oom_heap_kept_bytes` has no baseline for the same reason (0 on
every VMM, where the spec allows up to 2 MiB; the in-kernel test
`memory_full_of_cells_is_refused_cleanly` checks that bound).
`density.sched_p99_us` and `density.wake_p99_us` are gated since
`add-socket-wait-queues` (design D6). Before it they read the start of
the load, not its wake-ups: the 10,000 workers, forked beforehand, all run
for the first time when it starts (85 ms on QEMU, 560 ms on Firecracker,
which faults in guest memory on first touch), and the deadlines that pass
meanwhile, more than 1 % of the samples, waited behind them. The p99 moved
with how fast each runner faults in memory (13 to 28 ms on QEMU, 400 ms on
Firecracker) while the guest idled 70 % of the load. The latencies now
count from the first moment after the load starts at which no cell runs
or waits for a CPU (`settle_ns` in the breakdown line; a load that never
gets there counts from its start). In CI the p99 went from 13 to 23 ms to
about 3 ms on QEMU and Cloud Hypervisor, and from 400 ms to 7 ms on
Firecracker, within 19 % between runs.
Each worker keeps its operations one period apart from its first (change
`fix-density-p99`). Once the load's pairs were two cells joined by a
channel (task 2.8a of `add-cell-hierarchy`), a period counted from the
end of the last operation let a busy queue bunch the `ping` workers: each
round trip went through the queue three times, their operations ended
together, and came due together one period later, a burst that grew the
queue again every period. The p99 went from 0.1 to between 5.7 and 22 ms
on the AMD EPYC 7763 runners.
The agent turns are gated since `fix-ephemeral-ports`: they took
1 s in most runs on Firecracker and Cloud Hypervisor, because each boot
started its ephemeral ports at 32768, so its first connections reused
4-tuples the host still kept in `TIME_WAIT` from the previous run, and
smoltcp retried the refused SYN after 1 s.

The `rhizo-server-breakdown` line printed with the results says where the
load's time went (idle, system calls, scheduling decisions, host
operations; runs, socket wake-ups, faults), the longest latencies
(`sched_max_ns`, `wake_max_ns`) and how long the start of the load took
before latencies counted (`settle_ns`): simple counters in
`kernel/src/prof.rs`, until the permanent per-workload breakdown replaces
them.

Figures the kernel repeats a hundred times or more (`cell.spawn_us`,
`cell.run_us`, `cell.spawn_from_template_us`, the file and network
metrics) are the
minimum over five consecutive rounds of each round's median, so one noisy
moment of the host does not decide them.

Each timing is the median (and p90) of `--runs` boots after one discarded
warm-up boot. Lower is better for every metric not marked "higher is better".

## Where the time goes (spec `profiling`)

### Breakdowns

A second kernel, built with the `profile` feature, has hooks at every
transition of the kernel and charges each CPU's time to one part at a time
(`crates/rhizo-prof`). The parts are exclusive: a part nested in another (a
copy inside a copy-on-write fault) is not counted in it, and the parts add
up to `total`. `cargo xtask bench` boots it three times per VMM and
publishes the medians as `breakdown.<workload>.<part>_us`. Before
each, the kernel reads every page of its own image, or the host's first
mapping of one would count in the part that touches it:

| Workload | What |
|---|---|
| `cell_loop` | The cell benchmark loop: `hello` spawned and run to its exit 101 times |
| `fork_touch` | A fork of a cell holding 50 MiB written (a template), the child writing every page until it exits |
| `cpython_cold` | CPython answering one request from cold (where CPython is built) |
| `parallel` | With 4 vCPUs: sixteen CPU-bound cells (`spin 5`) on every CPU |

| Part | Time spent |
|---|---|
| `user` | In the cell's own code |
| `entry_exit` | Entering and leaving cell code: entries times the cost of one, measured on a cell that only calls `getpid` (an estimate; the rest of the cell's time is `user`) |
| `syscall` | Handling system calls other than socket calls |
| `fault` | Page faults: lazily resumed pages coming back, stacks growing |
| `cow` | Resolving copy-on-write faults |
| `frames` | The frame allocator and frame reference counts |
| `copy` | Copying and zeroing memory through the direct map |
| `net` | Socket calls and polling the network card |
| `sched` | Taking a cell to run and giving it back |
| `idle` | Waiting for work |
| `lock` | Waiting for a lock another CPU holds |
| `spawn` | Cell operations: spawn (loading included), fork, suspend, resume |
| `teardown` | Ending a cell: its address space and frames freed |
| `other` | The rest of the kernel |
| `total` | All of the above, summed over the CPUs |

The kernel also prints the scopes entered per part
(`rhizo-breakdown-counts`) and the eight system calls that took most time
(`rhizo-breakdown-calls`, `name=count/ns`). Without `profile` the hooks
compile to nothing, so no other figure is measured with them.

### Sampling: `cargo xtask profile`

```bash
cargo xtask --arch x86_64 profile [--vmm <name>] [--accel <a>] [--out <dir>] [--per-cell]
```

runs a kernel built with `sampling` (which includes `profile`): the same
workloads (five rounds each, CPython where built), accounted as above and
sampled. The PMU counts cycles of cell code only and interrupts every
100,000 (x86_64 counter 2 on vector 34; AArch64 event counter 1 on the PMU's
PPI); without a PMU the timer samples every 100 µs instead. Each sample is
the cell and its program counter; kernel addresses are not sampled (the
kernel runs with interrupts masked), its time is the accounted parts. It
writes to `target/profile` (or `--out`):

- `<workload>.folded`: `<workload>;<image>[;cell <id>];<function> <ns>`,
  the samples sharing the workload's `user` time by count, and
  `<workload>;kernel;<part> <ns>`;
- `<workload>.calls.folded`: `<workload>;<system call> <ns>` (each call's
  own time, nested parts included).

Functions come from `nm` on the image (CPython: the interpreter before it
was stripped); the Rust test cells are stripped, so their addresses fold by
4 KiB page. Render with `flamegraph.pl`, `inferno-flamegraph` or speedscope.

### Instructions and cycles

Where the guest has performance counters (`rhizo-pmu` in the output), the
`bench-cell` kernel runs its single-CPU benchmarks again with the PMU as
their clock (all but the fork benchmarks, which need memory the first pass
keeps), once counting retired instructions and once core cycles:
`<metric>_insns` and `<metric>_cycles`. Where it has none, these are listed
as skipped (`pmu/<vmm>`).

`cargo xtask bench` also runs both kernels once under QEMU's TCG with
`-icount shift=0,sleep=off` (`--accel icount`): the guest's clock advances
one nanosecond per instruction, so every figure the kernel times is a count
of retired instructions, the same on every run and every host (without the
network card; the disk answers when the host does, so no figure may depend on
when). These are the
`<metric>_insns/rhizo/<vmm>-icount` metrics, gated at +2 %
(`thresholds_pct.instructions`). `--no-icount` skips them; `--icount-only`
measures nothing else (the instruction-count CI jobs, below). Where the guest has a
PMU that counts instructions (QEMU's AArch64 CPU), its passes give the
figures they cover, exactly, and the clock the rest (the fork benchmarks;
AArch64's generic timer ticks every 16 instructions under `-icount`).

| VMM | Performance counters in the guest |
|---|---|
| QEMU TCG, x86_64 | None (QEMU emulates no x86 PMU): `-icount` gives the instruction counts |
| QEMU TCG, AArch64 | PMUv3: cycles; instructions only under `-icount` |
| QEMU (`microvm`, `q35`) and Cloud Hypervisor with KVM | What KVM gives the guest: on GitHub-hosted x86_64 runners it depends on the machine: some give Intel architectural performance monitoring with 8 counters, others none. So the PMU counts are recorded but not in the `ci` baseline (a gated figure missing on a VMM that ran fails the gate) |
| Firecracker with KVM | None: Firecracker hides the PMU from its guests (CPUID leaf 0xA cleared on x86_64) |

## Comparisons with existing mechanisms

Measured in the same `cargo xtask bench` run, on the same machine and with the
same clock as the cells (spec `comparisons`):

| Metric | What |
|---|---|
| `snapshot.restore_ms/linux/firecracker` | A Linux guest snapshotted through Firecracker's API (`Full`), restored by a new Firecracker process until the VM runs again: how Firecracker-based sandboxes resume and clone. First restore (cold page cache) dropped |
| `snapshot.restore_api_ms/linux/firecracker` | The `PUT /snapshot/load` request alone |
| `process.fork_us/linux-process/host` | `fork` of a host process holding 50 MiB written, child exits, parent waits (`bench/host/linux_process.c`) |
| `process.fork_call_us/linux-process/<host or firecracker>` | The parent's `fork()` call alone, holding 50 MiB written (pairs with `cell.fork_us`) |
| `process.fork_touch_us/linux-process/<host or firecracker>` | `fork`, the child writes every page of the 50 MiB and exits, the parent waits (pairs with `cell.fork_touch_us`) |
| `process.<metric>/linux-process/firecracker` | The same program as the `/init` of a Linux guest in Firecracker: the VM the cell figures come from, so both sides pay the same virtualization (spec `comparisons`) |
| `snapshot.restore_ms/criu/host` | `criu restore -d` of a dumped process holding 8 MiB written (`bench/host/criu_target.c`), as long as CRIU's log says it took (from its start to "Restore finished"). First restore dropped |
| `workload.cpython_cold_us/linux-process/firecracker` | The same static CPython, files and script in a Linux guest in Firecracker: `fork` and `execve` of `python3 /app/agent_demo.py`, output read from a pipe, until it exits (`bench/host/linux_cpython.c` as `/init`). Pairs with `workload.cpython_cold_us/rhizo/firecracker` |
| `workload.cpython_warm_us/linux-process/firecracker` | In the same guest, a CPython process that imported and warmed up the script forks one child per request; the child answers and exits normally, the parent waits (`bench/host/cpython_forkserver.py`, the pre-fork pattern). Pairs with `workload.cpython_warm_us/rhizo/firecracker` |
| `workload.numpy_cold_us/linux-process/firecracker` | The packages cell's files (the dynamically linked CPython, numpy and the libraries) in a Linux guest in Firecracker (1 GiB): `fork` and `execve` of `python3 /app/numpy_demo.py`, output read from a pipe, until it exits (`bench/host/linux_numpy.c` as `/init`). Pairs with `workload.numpy_cold_us/rhizo/firecracker` |
| `workload.numpy_warm_us/linux-process/firecracker` | In the same guest, a CPython process that imported numpy forks one child per request; the child runs the computation and exits normally (`bench/host/numpy_forkserver.py`). Pairs with `workload.numpy_warm_us/rhizo/firecracker` |
| `workload.agent_cpython_turn_us/linux-process/firecracker` | The same agent as a Linux process in that guest, which brings its network card up on the Firecracker tap device and reaches the same fake model: its turns, timed the same way. Pairs with `workload.agent_cpython_turn_us/rhizo/firecracker` |
| `workload.agent_cpython_model_us/linux-process/firecracker` | The part of its turns spent on the model, timed the same way. Pairs with `workload.agent_cpython_model_us/rhizo/firecracker` |
| `workload.agent_fork_us/linux-process/firecracker` | Its `os.fork` into the same three branches, from the first fork until every branch has written its first line to its pipe. Pairs with `workload.agent_fork_us/rhizo/firecracker`. The Linux process has no suspend-and-resume figure: CRIU is not in the guest (design D5 of `add-agent-workload`) |
| `process.spawn_us/linux-process/host` | `posix_spawn` of the same static `hello` the cell benchmark runs, until it exits |
| `workload.dynamic_run_us/linux-process/firecracker` | `posix_spawn` of the same dynamically linked `hello` the cell benchmark runs, with the same `ld.so` and `libc.so.6` at their paths in the guest's initramfs, until it exits (`bench/host/linux_process.c` as `/init`). Pairs with `workload.dynamic_run_us/rhizo/firecracker` |
| `workload.dynamic_run_us/linux-process/host` | The same on the benchmark host, with the host's own `ld.so` and `libc` |
| `workload.node_cold_us/linux-process/firecracker` | The same Node.js files and script in a Linux guest in Firecracker (1 GiB): `fork` and `execve` of `node --jitless /app/demo.js`, output read from a pipe, until it exits, median of 7 after a first run (`bench/host/linux_node.c` as `/init`). Pairs with `workload.node_cold_us/rhizo/firecracker`. Node.js cannot fork itself, so nothing pairs with `workload.node_warm_us` |
| `sandbox.run_ms/gvisor/runsc` | `runsc run` of a gVisor sandbox (systrap platform, no network) running the same static `hello`, until it exits. First run dropped |
| `snapshot.restore_ms/gvisor/runsc` | `runsc restore --detach` of a checkpointed sandbox running the idle cell program, until `runsc state` reports it running. First restore dropped |

Firecracker needs KVM for the guest's architecture, gVisor needs `runsc`
(the benchmark job installs a pinned release, checksum verified) and CRIU
needs `criu` and root (the benchmark job installs it); elsewhere each is
listed as skipped with the reason. Process baselines need a Linux host of the target
architecture. The README table puts each cell operation next to these figures;
a column not measured in that run shows "—", never a quoted number.

Rhizo's cell figures in that table are the ones measured with Rhizo itself
running in Firecracker, so both sides pay the same virtualization. GitHub's
runners are shared virtual machines (nested virtualization: every VM exit is
expensive), so publishable numbers come from the `dedicated` environment below.

## Environments and thresholds

`baseline.json` stores, per environment, the median of each Rhizo metric.
`cargo xtask bench --env <env> --check` fails when a metric is worse than its
baseline by more than its threshold. It also fails when the environment stores
no baseline of any figure of the run, as without `--env` (`local`):

| Environment | Where | Timing threshold | Deterministic threshold |
|---|---|---|---|
| `ci` | GitHub-hosted runners (shared, noisy): every metric on main and nightly (`bench.yml`), the `-icount` ones alone on pull requests | +100 % on time to ready; TSC cycles recorded but not gated | +1 %; instructions under `-icount` +2 % |
| `ci-arm` | The AArch64 instruction-count CI job (`ubuntu-24.04-arm`, no KVM): `--icount-only`, instructions on `qemu-virt-icount` | — (no timings) | instructions under `-icount` +2 % |
| `dedicated` | A self-hosted runner labelled `rhizo-bench`: bare metal or a pinned VM with KVM, fixed CPU frequency, nothing else running | +5 % | +1 %; instructions under `-icount` +2 % |

Breakdowns (`breakdown.`) and lock waits (`lock.`) are recorded but not gated
(entries of `ungated` that end in `.` cover every metric they start).

Why so wide: two CI runs of identical code differed by up to +41 % in time to
ready and +53 % in kernel cycles. Hosted runners land on different physical
machines whose TSC frequencies differ, so cycle counts are not comparable
between runs there. The `ci` gate therefore only catches gross regressions
(for example, a boot that doubles); the `dedicated` run is the precise one. It runs from the `bench-dedicated` workflow, started manually
(Actions → bench-dedicated → Run workflow) once such a runner is registered.

## Runner classes (change `bench-runner-class`)

Hosted runners fall into hardware classes of very different speed. In
issue #121, three classes appeared on main's runs, told apart by boot
cycles, `cell.syscall_ns` and the guest's PMU. On the slowest, several
timings (`cell.fork_with_files_us`, the agent turns, the control path on
Cloud Hypervisor) read 2.0 to 2.4 times their baseline on every VMM at
once, and the gate failed on noise. So every result names its runner, and
timings are compared with baselines of the same class where it has some.

`bench-results.json` holds `runner`: `model_name`, `cpu_family`, `model`,
`stepping` and `microcode` from `/proc/cpuinfo`, `cores`, `kvm`,
`guest_pmu` (whether a guest had performance counters) and `tsc_mhz`.
`tsc_mhz` is the TSC frequency in the host kernel's log, read with
`dmesg` or `sudo -n dmesg`, and is `null` when neither works.
`bench.yml` publishes `runner` as the `bench-runner`
annotation, and the printed table ends with a `runner:` line.

The class is the model name, normalized (`class` in `runner`): lower case,
`(R)` and `(TM)` dropped, every other run of non-alphanumeric characters
one `-`. For example, `Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz` is
`intel-xeon-platinum-8370c-cpu-2-80ghz`. The key is not inferred from the
figures: a regression must not move a run into a slower class.

`baseline.json` may hold `classes.<env>.<class>`, medians of timings for
one class. The gate compares a run's timings with its class's values where
the class has them, and with `environments.<env>` otherwise, with the same
thresholds. It always compares deterministic metrics and `-icount`
instruction counts with the default. A class may hold only timings that
`environments.<env>` has. Any other entry fails the gate, so a class can
neither loosen an instruction count nor add a metric.

A run whose class has no baselines does not gate its timings against
any one class's values (change `bench-class-gates`): over 40 runs on main,
seven CPU models served the job, each at its own level (median ratio of
its timings to the default from 0.68 to 1.04), and every timing failure
but one was a class compared against another class's values. Its
deterministic metrics, instruction counts and missing metrics still gate.

No class runs several times slower than every known one, though, and a
fault does (change `gate-unknown-classes`): in December 2026 a suspend
regression read 6.3 to 12.9 times the slowest known class on 12 runs of
unknown classes, all green, while no earlier run read more than 1.63. So
each gated timing name of an unknown class is compared, over its VMMs
together (geometric mean, as the learned gates below), with the slowest
value any known class holds for it (the default's or a class's), and
fails beyond 3 times. A fault of one VMM hides in that mean, so each key
(one VMM) also fails beyond 6 times its slowest known value (change
`unknown-key-factor`; no single key of those earlier runs read more than
3.53, Firecracker's `cell.snapshot_export_us` about 14). The gate prints:

```
unknown runner class: <model>; timings checked against 3 times the slowest known class
```

An environment with no classes at all (`dedicated`) gates timings against
its default as before.

A known class prints this instead:

```
runner class `<class>`: timings compared against its own baselines
```

When the gate fails on main, the timing-gate issue names the runner, its
class and that line.

### Learned gates per class (change `bench-class-gates`)

The `ci` timing threshold is 100 %: alone, it catches a doubling, not a
10 % slowdown. A class may also hold `class_gates.<env>.<class>.<name>`,
a percentage per metric name. The gate takes the geometric mean, over the
VMMs, of the run's values against the class's (inverted where higher is
better) and fails when it is worse than that percentage:

```
FAILED bench: benchmark regression: cell.spawn_us
  expected   at most 5% worse than runner class `intel-xeon-6975p-c` over its VMMs together
  actual     11.6% worse (geometric mean over the VMMs)
```

One VMM's timing alone is too noisy for a narrow gate (twice each key's
spread failed 7 of 10 steady runs in a replay); a regression in the
kernel shows on every VMM at once, and their mean is steady. Names in
`ungated` are not checked; the per-key threshold still applies. A gate
must name a timing the class holds and be a percentage below the
environment's timing threshold, or the check fails.

A class is learned from at least five runs on it, all of one code (a
change that moved a metric in between makes its old runs wrong
references), each run's `bench-results` artifact (`gh run download <run>
-n bench-results -D r1`) given with its own `--from`:

```bash
cargo xtask bench --env ci --learn-class <class> --from r1/bench-results.json ... --from r5/bench-results.json
```

It replaces `classes.ci.<class>` with the medians over the runs, except
a timing that one run already measured more than the timing threshold
worse than its median (it keeps the default's value), and
`class_gates.ci.<class>` with twice the spread of each name's geometric
mean over the runs, at least 5 %, rounded up, left out when not below
the threshold. Re-learning is how a class follows an intended change; it
is a baseline change like any other.

`intel-xeon-6975p-c` was learned from its 8 runs on main from run
50528039230 to 50584428355: 52 gates, 28 of them at 9 % or less. Learned
from the first 5, the later 3 passed, and a run with one metric made 10 %
slower on every VMM failed (design of `bench-class-gates`).

`workload.agent_fork_us` was raised by hand on this class by 2.8 %, what #632
costs it. Another 2.4 % it lost before #632 has no commit named (issue #1027)
and stays above the baseline on purpose, so the gate still goes red in some
runs.

Four of its metrics were changed by hand when the predictor barrier
between domains arrived (change `contain-speculation`), which this CPU
offers: `cell.switch_ns`, `cell.switch_untagged_ns`, `cell.run_us` and
`cell.spawn_us` hold the medians of three runs (51492762035, 51501434425
and 51504793977), not the five of a learned class. Their gates stayed.

`cell.save_diff_us`, `laptop.resume_us` and
`workload.agent_suspend_resume_us` were lowered by hand, here and in the
default, once main had long read far less: the medians of the class's first
five runs since #979 (52294823473, 52320374758, 52368114152, 52377318518 and
52420423508). The gate of the last went from 6 to 11 %, twice the spread of
those runs. The class got its own p99 values on Cloud Hypervisor then
(`density.sched_p99_us`, `density.wake_p99_us`).

Seven more were lowered by hand on this class alone, to the medians of its
first five runs with #1124 (52630859459, 52654948514, 52674407548, 52678173738
and 52710742317): `cell.suspend_diff_us`, `laptop.suspend_us`,
`workload.python_warm_us`, `cell.crowded_move_us`, `module.add_us`,
`module.add_numpy_us` and, but on `qemu-q35`, where it reads no less,
`laptop.resume_turn_us`. The two of `module.add` had no gate of their own and
got 13 and 11 %, twice the spread of those runs.

The default `ci` baseline was measured on the class with the guest PMU
(about 6.5 M boot cycles on `microvm`, `cell.syscall_ns` 68). The first
run that recorded its runner landed on it, an `Intel(R) Xeon(R) 6975P-C`
(class `intel-xeon-6975p-c`).

`classes.ci.amd-epyc-7763-64-core-processor` (issue #121) holds only the
timings that run slow on that class: those whose median over the class's
runs on main is at least 1.5 times the default baseline and 1.4 times the
median of the `intel-xeon-6975p-c` runs (`cell.run_us`, the agent turns,
`laptop.resume_turn_us`). Each value is that median over the class's
runs, as the default stores a median; the threshold is the default's.
`cell.suspend_us` is there too, lower than the default: the class runs it
faster since the suspends come before the exports (design D5 of
`report-what-stays-free`). It also holds its own `cell.save_diff_us`,
`cell.spawn_us`, `cell.resume_touch_us`, `laptop.resume_us`,
`workload.agent_suspend_resume_us`, `workload.dynamic_run_us` and the p50 and
p99 of `density.sched` and `density.wake`: medians of five runs (52300219422,
52335616465, 52393730756, 52395062130 and 52420779955), but for the two p99
on Cloud Hypervisor, set higher so that twice the spread of the five fits.
Everything else on that class gates against the default.

The default's p99 of `density.sched` and `density.wake` judge unknown classes
only: they are the highest that main read on any class from run 52294823473
to 52447837665.

### Figures with two levels (change `gate-lowest-boot`)

A boot can sit on one of two levels for a reason outside the kernel. The
median of a run's boots then falls on either level, or between them. The
gate compares the lowest boot instead, on every VMM alike, and the baseline
holds that value too. A loss in the kernel is in every boot, so the lowest
one shows it. What only some boots have, a loss in the kernel among it, no
longer fails the gate: it shows in the printed boots and in the report
described below. A metric is on this list (`LOWEST_OF_BOOTS` in
`xtask/src/bench.rs`) only when its cause has been shown, never for noise:

| Metric | Boots | Why it has two levels |
|---|---|---|
| `cell.switch_untagged_ns` | 5 | Cloud Hypervisor gives its vCPU a core of its own, so the vCPU waits while anything else of the host runs on the sibling CPU. 17 % of the boots on `amd-epyc-7763` and `9V74` read 900 ns or more, the others about 260 to 350 (issue #259) |
| `chat.turn_us` | 3 | The same, the other way round: when the client's thread sits on the sibling CPU, it waits until the vCPU stops: 1.67 ms, every second turn, in 16 % of the boots on `amd-epyc-7763` (issue #259). A user's client on such a host meets the same |
| `workload.agent_cpython_model_us` | 5 | As for `chat.turn_us`, with the thread of the host's fake model: 0.8 to 1.85 ms in place of 0.1 to 0.3 for the median request of a boot, in 18 of 191 boots on five classes, in none of 59 on `intel-xeon-6975p-c`, and in none on Firecracker or QEMU. In 16 traced boots, every request over 0.7 ms had that thread ready to run and put off a CPU whose sibling ran the vCPU (issue #259). A user's model server on the same host can meet the same |
| `workload.agent_cpython_turn_us` | 5 | It holds the request of the row above |

`--check` prints what every boot read and how many are over the limit. When
most of them are, in two finished runs in a row of a class, the
timing-gate issue gets a comment, though the gate passed. On an unknown
runner class the lowest boots are compared as every timing there: over the
VMMs together with 3 times the slowest known class, and one VMM alone with
6 times; the number of boots over is counted at 3 times.

`cell.switch_fp_ns` has the same two levels on Cloud Hypervisor, but no
baseline, so nothing gates it and it is not on the list. It gets both once
five runs on one class exist.

## Where the gates run (change `faster-ci`)

A timing gate on a shared runner fails on noise often enough to cost
re-runs (three of the last four re-run pull requests before this change
were timing regressions that passed on the same commit), and a pull
request waited for the whole 6-minute timing run. So CI splits them:

| When | What runs | Gate |
|---|---|---|
| Pull request touching code | `cargo xtask bench --icount-only --env <env> --check`: x86_64 (`icount-x86_64`, environment `ci`) and AArch64 (`icount-aarch64`, `ci-arm`), each figure counted once (they are deterministic: no medians) | Blocking: `-icount` metrics only, +2 % |
| Pull request touching code | `cargo xtask bench --cells-only --vmm qemu-microvm` (`icount-x86_64`): the timed cell benchmarks once with KVM, on one CPU and on four, and the dataset workload | Blocking: every figure measured; no time is gated |
| Push to main, nightly, manual (`.github/workflows/bench.yml`) | `cargo xtask --arch x86_64 bench --env ci --check`: every metric, timings over `--runs` boots, the comparisons, and the metrics with no instruction count (density percentiles, network round trips, wall times on Firecracker and Cloud Hypervisor, deterministic sizes) | The full `ci` gate; a failure opens or updates the issue "bench: timing gate failing on main" with the metrics, the run and, for each metric, the merges between the class's last run within the limit and its first over it |
| Push to main | The AArch64 instruction counts again (`icount-aarch64` in `ci.yml`), for the README | `ci-arm` |

`--icount-only --check` compares only metrics of the VMM that ran (as
for any `--check`), so on a pull request the timing metrics of the `ci`
baseline are neither measured nor reported missing. A pull request that
expects to change timings can still run `bench.yml` by hand on its
branch (Actions → bench → Run workflow) and quote the result.

## AArch64 in CI: instruction counts, no timings

No GitHub-hosted ARM runner a public repository can use accelerates an
AArch64 guest. A probe on every free ARM label (2026-11-21, runs
44855293209 and 44855941291 of this repository; design D1 of
`add-aarch64-bench`):

| Runner | Machine | Result |
|---|---|---|
| `ubuntu-22.04-arm`, `ubuntu-24.04-arm`, `ubuntu-26.04-arm` | Azure VM, Neoverse-N2 (Cobalt 100) | no `/dev/kvm`; the kernel logs `kvm [1]: HYP mode not available` (it starts at EL1) |
| `macos-15`, `macos-26` | Apple M1 (Virtual) | `kern.hv_support: 0`; QEMU `-accel hvf` fails with `HV_UNSUPPORTED` |
| `windows-11-arm` | Azure VM, Cobalt 100 | no virtualization extensions in the guest; and Rhizo's VMMs need KVM |

GitHub's documentation says the same for macOS ("Nested-virtualization is
not supported due to the limitation of Apple's Virtualization Framework",
[GitHub-hosted runners](https://docs.github.com/en/actions/reference/runners/github-hosted-runners),
also for the M2 larger runner); larger ARM runners are billed for public
repositories ([Actions billing](https://docs.github.com/en/billing/concepts/product-billing/github-actions))
and run on the same Azure Cobalt 100 sizes, which do not support nested
virtualization ([Dpsv6 series](https://learn.microsoft.com/azure/virtual-machines/sizes/general-purpose/dpsv6-series)).
The AArch64 job's step "Report whether this runner offers KVM" keeps
watching for a change.

Timings under emulation would measure QEMU's translator, so the AArch64
instruction-count job (`icount-aarch64` in `.github/workflows/ci.yml`, next
to the AArch64 tests in `ci-arm64`) runs:

```bash
cargo xtask --arch aarch64 bench --icount-only --env ci-arm --check --output bench-results-aarch64.json
```

the same instruction counts as x86_64's, on `qemu-virt-icount`, gated at
+2 % against the `ci-arm` baseline (breakdowns and lock waits ungated). It
publishes them as `bench-aarch64-medians` and `bench-aarch64-results-N`
annotations, apart from the x86_64 `bench-results` artifact of `bench.yml`.

Each `-icount` run keeps what the kernel printed within its 60 s limit
(`RUN_TIMEOUT`). Emulated on the ARM runner, the AArch64 run reaches that
limit in the language runtimes (MicroPython, CPython, the agent), so it
measures only the figures the `bench-cell` kernel prints before them: the
spawn, run, switch, fork, workload and WebAssembly counts, then the
loopback and snapshot counts (`cell.resume_insns`,
`cell.tcp_resume_insns`; change `gate-aarch64-resume`), the host
operations among 4,000 grants (`cell.crowded_*`; change
`index-grants-per-cell`) and the channel counts
(`cell.channel_rtt_insns`, `cell.handle_pass_insns`, `cell.revoke_insns`,
`cell.grant_insns`; `add-cell-hierarchy` 2.9, and
`cell.handle_pass_policed_insns`; `park-idle-cells` D10;
`cell.channel_rtt_input_insns`) and the view counts
(`cell.view_grant_insns`, `cell.view_read_insns`, `cell.own_read_insns`;
`add-cell-hierarchy` 3.5; `cell.view_end_insns`) and the child count (`cell.child_spawn_insns`;
`add-cell-hierarchy` 4.4) and what volumes cost others (`volume.*`;
`add-volumes` 3.4b), not gated yet, and the dynamic program
(`workload.dynamic_run_insns`; `count-dynamic-start`). The figures
printed after the runtimes (threads, files, `cell.syscall_insns`) and
the counter passes are not measured there, and
`ci-arm` has no baseline for them. A new figure that AArch64 should gate
is printed before the runtimes.

## Measuring on real ARM64 hardware (`dedicated`)

Any ARM64 Linux machine with KVM works; the benchmarks only need QEMU,
Firecracker and Cloud Hypervisor to run guests with hardware acceleration.

| Machine | Notes |
|---|---|
| Raspberry Pi 5 (8 GB) | Cortex-A76; use a 64-bit OS with KVM enabled (Raspberry Pi OS 64-bit or Ubuntu Server). Cheapest option; thermal throttling: add a fan and fix the CPU governor |
| Orange Pi 5 / RK3588 boards | Cortex-A76 + A55: pin the benchmark to the big cores (`taskset -c 4-7`) |
| Cloud bare metal | AWS Graviton `*.metal` (e.g. `c7g.metal`), Ampere Altra servers (Oracle A1 bare metal, Hetzner RX): closest to production |

Setup, once:

```bash
sudo apt-get install -y qemu-system-arm
```

```bash
ls -l /dev/kvm
```

```bash
sudo cpupower frequency-set -g performance
```

Then register the machine as a self-hosted GitHub Actions runner with the
labels `self-hosted`, `rhizo-bench` and `arm64`, and start the
`bench-dedicated` workflow with `arch: aarch64`. The first run downloads the
AArch64 Firecracker and Cloud Hypervisor releases, which are not pinned yet:
check them, add their SHA-256 to `xtask/src/tools.rs` (the run prints them),
and commit the result before trusting the numbers. To try once before
pinning: `RHIZO_ALLOW_UNPINNED=1 cargo xtask bench`.

## Updating a baseline

A change that is taken back needs the same whole paired bench as one that
goes in: both kernels in turns on the same machines, every metric looked at.
What it gave since may not be what it was made for.

A baseline changes only on purpose, in a pull request that explains why:

```bash
cargo xtask bench --env dedicated --update-baseline
```

CI publishes its measured results as the artifact `bench-results` of the
`bench` workflow (runs on main, nightly; the whole `bench-results.json`,
also when the gate fails). Take one run's and adopt it as the `ci`
baseline:

```bash
gh run download <run> -n bench-results
```

```bash
cargo xtask bench --from bench-results.json --env ci --update-baseline
```

The `icount-aarch64` job's `bench-aarch64-results-N` annotations (take a
run on main), joined in order, are the `ci-arm` results:

```bash
cargo xtask bench --from results-aarch64.json --env ci-arm --update-baseline
```

The baselines of a new runner class come from one run on that class
(its `bench-results` artifact, as above):

```bash
cargo xtask bench --from bench-results.json --env ci --update-baseline --class <class>
```

This writes `classes.ci.<class>`: the run's timings that the default `ci`
baseline has, and nothing else. It learns no gates: `--learn-class` (above)
learns both from five runs. It refuses results measured on another
class, and it refuses a class that already has baselines. Change an
existing class by hand, with the reason. A new class, like any baseline
change, needs the project owner's approval in its pull request: give the
runs it comes from, and their spread against the class's other runs. The
gate never adds or raises a baseline by itself.

`--check` prints `baseline left behind: ...` for each gated metric that reads
under half its baseline, or over twice where higher is better: a large loss
there would pass. Lower it, unless the metric changes between two levels from
run to run. On an unknown runner class only counts are looked at.

## Two commits in pairs

```bash
gh workflow run pairs.yml -f base=<commit> -f head=<commit>
```

runs the whole benchmark of two commits in turns, three rounds on each of
four machines, then the cells' figures of both on `microvm` with every
function on a line of 64 bytes: about two hours. Both kernels are built first,
plain and with cells, and a job ends there if one does not build. Compare within a round, then
across the machines: the artifacts are `pairs-N`.

Where the linker puts the functions moves `cell.run_us`, `cell.run_kpti_us`,
`cell.switch_untagged_ns` and `cell.syscall_ns`. The same code in six orders
read 26 % apart in `cell.run_us` (EPYC 9V74, run 52532570684); three orders with
aligned functions read 0.4 % apart there and 0.8 % on a 7763 (run
52527775817). So, for these four:

- A step in both pairs is the code.
- A step as built only is place. The pull request says so, with the run.
- A step with aligned functions only is looked at.
- The limit: alignment can hide a loss that comes from which functions lie
  side by side, so the pair as built is never left out. Seen on two classes,
  both EPYC; on a Xeon 6973P-C `cell.switch_untagged_ns` still read 4 % apart
  with aligned functions, and 2.5 % the other way as built (run 52553454344).

A figure of `laptop` can move by the host's backing of a new 2 MiB when the
kernel's image changes size. Count first uses of memory before looking for
another cause.

"Place" excuses no loss without the aligned pair of that very change. When the
gate on main is red on one of the four, the aligned pair of the merges in its
range comes before anyone searches the code.

Alignment does not steady `cell.resume_us` (three orders, aligned: 19 % apart
on both classes), `cell.resume_eager_us` (3.0 and 7.5 %) or `cell.suspend_us`
(5.1 and 4.0 %), nor `cell.fork_us` (rounds of one pair on one machine: from 1 %
less to 48 % more). Why is open.

By hand, for any commit: put
`CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="-C relocation-model=static -C llvm-args=--align-all-functions=6"`
before `cargo xtask bench`, in a worktree with a `target` of its own.

## README chart

```bash
cargo xtask bench --readme
```

regenerates the chart in the README from a fresh measurement (or from stored
results with `--from`). Prefer numbers from the `dedicated` environment.
A second `--from` with the AArch64 job's results adds a table of
instructions per operation on both architectures (a metric in both files
is an error). `python3 docs/img/gen.py bench-results.json` draws the README's
charts. The hand-drawn diagrams, which hold no measurements, come from
`python3 docs/img/diagrams.py`; those that move are SVGs with a CSS animation,
drawn so that they tell the whole story standing still. `node
docs/img/check.js` renders every image, still, in light and dark and fails on
text without 12 units of padding, clipped or overlapping elements, misplaced
arrows and contrast under WCAG AA.
