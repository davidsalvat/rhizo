# Tasks

## 0. Design

- [x] 0.1 Measure where an idle cell's memory goes on both architectures (D1) and survey the levers (D2); proposal, design and delta specs; verify `openspec validate park-idle-cells --strict`

## 1. Page list (library, no hotspot)

- [x] 1.1 `rhizo-mm`: take a cell's own half into a sorted list of leaf entries (freeing its own tables, dropping shared ones) and install a list back, sharing a frozen template's tables (D3); verify `cargo test -p rhizo-mm park` (properties: a page table parked and unparked maps the same frames with the same flags; every frame's references are unchanged; no table leaks)

## 2. Kernel (hotspots `Live`, `Host`, scheduler: after W3, D6)

- [x] 2.1 `Host::park`, unpark on pick, suspend from the parked form (D3, D4); verify the in-kernel `a_parked_cell_wakes_on_its_deadline`, `a_parked_cell_wakes_on_its_socket` and `a_parked_cell_suspends_and_resumes` on both architectures
- [x] 2.2 Parking under memory pressure, furthest deadline first (D4); verify the in-kernel `pressure_parks_waiting_cells_before_refusing` on both architectures
- [x] 2.2b Wake-ups and signals of a parked cell whose tables do not fit are not lost (D4, "Short of memory for its tables"): `wake` leaves it parked, a notice that wakes none of its threads is posted into its records, `SIGKILL` ends it, one that wakes a thread is kept for when it has its tables (`run_slice`, `Host::take`); verify `cargo test -p rhizo-abi signals_notice_wakes_only_what_it_says` and the in-kernel `a_parked_cell_is_woken_short_of_memory`, `a_parked_cell_is_signalled_short_of_memory`, `a_signal_that_wakes_nothing_leaves_a_parked_cell` and `sigkill_ends_a_parked_cell_short_of_memory`, each failing on main, on both architectures

- [x] 2.3 Free page reporting (D8): `rhizo-mm`'s touched-since-reported bitmap per 2 MiB block and the choice of blocks (verify `cargo test -p rhizo-mm report`), `rhizo-virtio`'s balloon device with page reporting only (verify `cargo test -p rhizo-virtio balloon` against the host test double), the kernel's report at the threshold and `balloon::report`, the device added by `xtask` on every VMM that offers it; verify the in-kernel `freed_blocks_are_reported_once` and `a_reported_block_is_allocated_again` on both architectures, and `cargo xtask ci` on both
- [x] 2.7 Blocks freed before the VM goes quiet reported (D8, "Limit"): when a CPU is about to idle with blocks due or a period not ended, the period ends, and a later idle look after about a second with nothing freed since reports them, the time coming in through the idle loop's deadlines (rule 2); verify an in-kernel test where a cell frees memory, the VM stays idle, and the blocks are reported with no explicit call, on both architectures
- [x] 2.8 Short of frames during a report (D8): `memory::OUT`, `memory::ROUNDS` and the bounded wait for a round on the last try of a frame or of room; verify the in-kernel `allocations_wait_for_a_report` on `ktest-smp`, failing with the wait turned off and with a wait for every frame to be back, on both architectures, and the `-icount` counts of `fork`, `spawn` and `cow_fault` within a few instructions of main's

## 3. Benchmarks

- [ ] 3.0a A bounded exposure check (D10: P1 to P4): handle-end counts kept by `Grants`, walks skipping subtrees without them, one walk per group of walkers, policies sorted by content, `CHECK_WORK_MAX` with `TooComplex`; checks no longer run on lowering an egress; verify `cargo test -p rhizo-cap` (property: the bounded check equals the oracle on random operations, and the kept counts equal fresh ones; the honest shapes at 1,000 cells admitted; the ring refused), the in-kernel test of a tangle refused while the parent cuts its network and kills it on both architectures, and the lock-wait figure of D10 measured
  The code and its host tests are in main (#404). Left: the in-kernel test of a
  tangle, and the lock wait measured (D10 has an estimate).
- [ ] 3.0 The table of cells at 261,120 (D9), after D9's items 1, 2, 3 and 5 (each its own PR), and only once a frame's reference counts are four bytes in main (task 1.4 of `count-inherited-memory`, with its compile-time check against `CELLS_MAX`: today `Refs::extra` in `kernel/src/cell/frames.rs` has two bytes, `SPLIT` takes `u16::MAX`, and `share` panics the kernel at the 65,536th reference, every cell of the bound sharing one frame); the other 16-bit numbers near cells were checked and need nothing (`TagPool` hands out at most what the hardware has and runs the rest untagged; `children` per node stays at most `CHILDREN_MAX`, 1,024): `CELLS_MAX`, `Tree.nodes` growing by an eighth above 2^16 nodes, reserved roots' running sum, `least_urgent`'s cursor; verify `cargo test -p rhizo-cap`, the in-kernel `copies_leave_the_reserved_cells` on both architectures, and each row of D9's table timed in the VM at the bound (under 10 ms)
- [ ] 3.1 `cell.parked_bytes`, `cell.unpark_us` and `density.oom_parked_cells` (D7), with their baselines; verify `cargo xtask bench --check` on both architectures meets the targets
- [ ] 3.2 `density.returned_bytes` (from the forks live to after their report, every free block reported before them) and `cell.report_insns` (8 blocks without the device) (D8) with their baselines, queued behind the baseline hotspot's holder; verify `cargo xtask bench --check` on both architectures, `density.returned_bytes` at least 90 % of the memory the forks touched with KVM
