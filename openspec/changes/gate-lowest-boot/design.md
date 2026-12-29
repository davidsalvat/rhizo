# Design

## D1. The lowest boot, for named metrics only

A loss in the kernel is in every boot, so it raises the lowest one too. A
loss that only some boots have does not, and the median of a figure with one
level would show it: so this is not a rule for all metrics, and noise is no
reason to be on the list. The cause must have been shown:

| Metric | Shown by |
|---|---|
| `cell.switch_untagged_ns` | 742 of 4,468 boots on four EPYC machines read 900 ns or more; the wait goes with other work on the core's second thread |
| `chat.turn_us` | the host's scheduler traced in 237 boots: in all 344 slow turns of the 37 slow boots the client waits for a CPU whose sibling runs the vCPU |
| `workload.agent_cpython_model_us`, and `workload.agent_cpython_turn_us`, which holds it | the scheduler traced in 16 boots: in all 230 requests over 0.7 ms the model server, ready to run, waits for a CPU whose sibling runs the vCPU |

`cell.switch_fp_ns` has two levels as well, but no baseline: nothing gates it,
so nothing changes for it.

## D2. One value for both gates

`Metric::gated` is the value for the limit of each key, for a class's gates
over its VMMs, and for baselines written or learned. Results from before this
change have no boots; their median stands in.

## D3. What stays visible

The median is still reported. `--check` prints every boot and the number over
the limit. Most boots slow in one run is chance (three of three, or two, on
`amd-epyc-7763`: 7 % of runs); twice in a row on one class gets a comment on
the timing-gate issue, not a red run.
