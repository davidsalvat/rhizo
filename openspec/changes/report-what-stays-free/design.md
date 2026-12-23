# Design

## Context

The figures in the proposal come from the diagnostic branches `diag-main`, `diag-ir` and `diag-only`: bench runs 51405935040, 51402029792 and 51402035261. Each kept one bit per 2 MiB block that had been reported. A report of a block whose bit was already set counted as "reported a second time". After a workload, a reported block holding an allocated frame counted as "in use again".

## D1. Measure, then choose (no code of A or B before the figures)

**The runs.** One bench run per option, on one runner class: A, B and C, each with the counters. Runs on the same branch cancel each other, so each option gets its own branch.

**The choice.** The option with the smallest `density.busy_backed_bytes` whose gated timings are within main's own spread on that class (main's last runs there) is chosen. If A's figure is within 10 % of B's, A is chosen: it is less code and costs nothing on the running path.

**The spec deltas** are written for B, which keeps most of today's text. If A is chosen, task 1.3 rewrites the `physical-memory` delta to remove the running path, before any code.

**What is not settled by this.** The host's time per fault. The figure that stands in for it is the count of blocks taken again, multiplied by 512 first touches.

## D2. The counters

- `REPORTED`, which exists, and `AGAIN`: a block reported while its bit in a 64-bytes-per-GiB bitmap is set.
- The bit is set when the device has used the report.
- Printed in the `rhizo-balloon` line that `xtask` already shows (`longest_idle_look_ns`, `longest_running_report_ns`). Shown, not gated: the counts follow the benchmarks' order, not the code's speed.
- On main the counts were the same in every one of 20 VMs. A change in them is a change of behaviour, and the pull request that makes it says so.

## D3. `density.busy_backed_bytes`

- The harness of `density.returned_bytes` (task 3.2 of `park-idle-cells`) reads the VMM's proportional set size.
- This metric reads it after 1,000 forks of an idle template have ended. Meanwhile one cell allocates and frees 8 MiB every 50 ms for 10 s, so no CPU idles for a period and the quiet path does not run.
- C and B give memory back during those 10 s, and A does not. The metric is the cost of A, in bytes.
- Lower is better. Its baseline comes with the pull request that adds it, in the next baseline pull request.

## Alternatives

- **Report on the running path only past a fraction of free memory.** That needs a threshold to size per VM, and it still reports the gap between two rounds.
- **Keep reported blocks last in the allocator's order.** That changes the allocator's hot path and its order (`reuse-freed-frames`, D1), which this avoids.
