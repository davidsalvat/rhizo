# Gate figures with two levels on their lowest boot

## Why

On Cloud Hypervisor a boot of `cell.switch_untagged_ns` or `chat.turn_us`
sits on one of two levels, by where the host's threads fall on a core whose
other thread runs our vCPU (issue #259). That is the host's part of the
figure, not the kernel's, and it stays: it keeps two VMs from sharing a core.
The median of a run's boots falls on either level or between them. So the
gate is red without a loss, and the limit had to be so wide that a loss of
1 ms in every chat turn would pass it on `amd-epyc-7763`.

## What Changes

- For metrics named one by one, each with its shown cause, the results hold
  what every boot read, and the gate compares the lowest boot.
- `chat.turn_us` is taken from three boots instead of one.
- The CPython agent's turn and its request to the model
  (`workload.agent_cpython_turn_us`, `workload.agent_cpython_model_us`) are
  on the list too: the host's model server waits as the chat's client does.
- Their baselines are taken by the same rule. They go down or stay.
- The gate prints every boot and how many are over the limit. When most are,
  in two finished runs in a row of one class, the timing-gate issue says so.

No other metric changes. The limits in percent stay.

## Impact

- Specs: `benchmarks`.
- Code: `xtask/src/bench.rs`, `xtask/src/control/timing.rs`,
  `.github/scripts/red-range.py`, `.github/workflows/bench.yml`,
  `bench/baseline.json`.
- Two more boots with a chat agent on each VMM in a full benchmark run.
