# Find what spreads the workload timings that fail the gate on main

## Why

The timing gate on main (issue #259) failed on three workload timings
between runs 50711543387 and 50725192674. None of them is a regression
at a commit (design D1 has the runs):

- `workload.numpy_warm_us` and `workload.node_warm_us` on class
  `intel-xeon-6975p-c` move by up to 22 % from one run to the next on
  identical code, on every VMM of the run at once (so the geometric
  mean of the learned gate does not average it out), while their boots
  within a run agree to 1 to 3 %. The same runs move the other
  timings with a large working set (`workload.numpy_cold_us`,
  `workload.node_cold_us`, `density.suspend_us`, `density.kill_us`, the
  density percentiles; correlation 0.85 to 0.95 over 13 runs), and
  leave the small ones (`workload.cpython_warm_us`, `cell.run_us`) and
  `cell.fork_touch_us`, a sequential copy, alone. The machine the runner
  VM lands on sets them; more boots or samples per run cannot remove it.
- `workload.agent_turn_us/rhizo/cloud-hypervisor` on class
  `amd-epyc-7763-64-core-processor`: on Cloud Hypervisor only, a boot
  now and then has its turns, or its resumed turns, take 1.5 or 2.0 ms
  instead of about 0.6 ms (7 such phases in 99 boots of 33 runs, on
  three classes, before and after `cow-small-pages`; never on QEMU or
  Firecracker). `chat.turn_us` on Cloud Hypervisor shows the same
  values. Run 50719026929 had two of its three boots hit, so the median
  over boots doubled.

Widening the gates would hide a real 10 % regression on these
workloads. This change measures what the existing figures cannot tell
apart, so that the fix that follows changes the measurement, not the
threshold.

## What Changes

- The runner's memory latency (`runner.mem_latency_ns`): `xtask`
  times dependent loads over a 256 MiB buffer on the host before the
  benchmarks, recorded with the runner and published in the
  `bench-runner` annotation. Not gated. Removed again: it explains no
  gated timing (design D6).
- The laptop workload reports, per boot and per phase (turns, resumed
  turns), how many turns took over 1 ms and the longest, and how late
  the boot CPU's timed waits ended during those phases, published as
  `breakdown.laptop.*` (not gated).
- After ten runs on main per class, a follow-up change takes one of
  the measurement fixes of design D4 with those numbers, or reports
  why neither holds.

No threshold, gate or baseline changes here.

## Impact

- Specs: `benchmarks` (laptop turn stalls, the chat turn's split).
- Code: `xtask/src/bench.rs` (runner record, the laptop line),
  `kernel/src/workloads.rs` (the laptop line), `bench/README.md`.
- No kernel behavior change outside the `bench-cell` laptop workload;
  no benchmark changes value.
