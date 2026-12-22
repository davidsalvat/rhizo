# Proposal

## Why

The laptop workload hangs now and then under QEMU TCG: the VM times out
with no `rhizo-laptop` line (seen locally on x86_64 `qemu-q35` and
`qemu-microvm`, about once in 10 to 15 boots, on main before and after
change `steady-workload-timings`). Debug prints placed the hang right
after the template's `ready`: the first agent forked from it never prints
`open`.

The cause is the race change `fix-lost-wakeup-smp` fixed for the server
workload. The laptop freezes its `agent` template as soon as it has
printed `ready`, but the template is asleep only after its next call, an
hour's sleep. A slice that ends between the two (more likely under
emulation, where new code is slow to translate) freezes a runnable
template: its agents find no sleep to expire, all start the hour's sleep,
and `host.step()` waits in the idle loop, so `wait_for`'s 30 s guard never
fires.

## What Changes

- The laptop workload freezes its template only once it sleeps
  (`Host::waits`), as the server workload does.

## Capabilities

- `benchmarks`: the laptop template is frozen asleep.

## Impact

- `kernel/src/workloads.rs` (laptop) only, in benchmark kernels. On a run
  where the template already slept at `ready` the loop takes no step, so
  the laptop figures stay the same; no `-icount` metric runs this code.
