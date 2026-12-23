# Report only what stays free while cells run

## Why

The kernel reports free 2 MiB blocks to the host on two paths (change `park-idle-cells`, D8):
- **As frames are freed** (`balloon::report_if_due`, from `sched::end`, #419). It runs once 16 MiB were freed, and takes the blocks that stayed free over the period since the previous such report.
- **When the VM goes quiet** (task 2.7, #429). It runs about a second after the last frame was freed.

Counters added for #429's review show that the first path reports memory that is about to be used again. Three diagnostic branches, never merged, counted it during the benchmarks: `diag-main`, `diag-ir` and `diag-only`. The figures were the same in each of the 20 agent VMs of each run:

| Point in the benchmark VM | Reported as frames are freed | Reported when quiet | Reported a second time | Once reported, in use again |
|---|---|---|---|---|
| before the agent workload | 61 | 0 | 5 | 6 |
| after it | 65 | 0 | 9 | 8 |

- **Up to 17 of the 65 blocks came back:** 9 were reported a second time, and 8 hold a frame again. Six of those came back during the agent workload alone.
- **Each block that comes back costs the host 512 first touches:** an EPT or stage-2 fault and a zeroed page each. The host's time for them is not measured. The VMMs' fault counts are not in CI's logs.
- **The quiet path reported nothing in the benchmarks,** because no benchmark VM stays quiet for a full period. So today the benchmarks exercise only the first path.
- **Nothing is reported on the branch without the first path** (`diag-only`). That gives the timing benchmarks a clean reference.

The period of the first path has no length in time. It is the time between two reports, and a busy VM can end one within milliseconds. A block free over two close reports is not memory that "stayed free". It is the gap between two rounds of the same workload, which is what issue #259 was.

## What Changes

This proposal measures first and decides after (design D1). B is the default (decided by the coordinator). It decides between:
- **A. Drop the first path.** The quiet path alone gives memory back, about a second after the VM goes quiet. A VM that never goes quiet gives back nothing until it does.
- **B. Keep the first path, for blocks free for at least a second.** A period of the first path ends only when it has lasted at least `QUIET_NS` (1 s, `rhizo_mm::quiet`). The time is passed in, as the quiet path takes it (rule 2).
- **C. Keep it as it is.**

What the proposal adds:
- **Two counters, shown by `cargo xtask bench` and not gated** (D2): `balloon.reported_blocks` and `balloon.again_blocks`, the blocks reported a second time. They cost one bit per block (64 bytes per GiB) and one load and one or per reported block.
- **A metric of memory while busy** (D3): `density.busy_backed_bytes`. It is the VMM's proportional set size at the end of a run that ends 1,000 forks and keeps working for 10 s without going quiet. It is measured as `density.returned_bytes` is (task 3.2 of `park-idle-cells`), and starts after that task.
- **At least 3 bench runs of each of A, B and C on `intel-xeon-6975p-c`** (D1), counted against the metric, the counters and the gated timings (`cell.suspend_p90_us`, `workload.agent_fork_us`, `workload.numpy_warm_us`). The choice and its figures go in this change before any code of A or B.

## Impact

- Specs: `physical-memory` ("Free blocks reported to the host": the period of the first path), `benchmarks` (the counters and `density.busy_backed_bytes`).
- Code: `kernel/src/balloon.rs`, `kernel/src/cell/sched.rs` (one call, for A), `crates/rhizo-mm` (`quiet.rs` or `frames.rs`, for B), `kernel/src/cell/bench.rs`, `xtask/src/bench.rs`.
- Order: after #507, and after task 3.2 of `park-idle-cells`, which brings the harness that reads the VMM's memory. It is archived after `park-idle-cells`, whose requirement it modifies.
