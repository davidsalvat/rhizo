# Proposal

## Why

`cargo xtask --arch aarch64 test --only ktest-node` failed in pull
request #479 (job 158705816736, its runner busy with two other VM steps)
with `PANIC at kernel/src/tests/node.rs:87:35: cell 3 printed past its
pause`. The template of `a_node_cell_suspends_resumes_and_forks` printed
`warm`, then its answer, with no moment when every thread waited.

The window is in the script, not the host. With the argument `wait`,
`cells/node/demo.js` prints `warm` and arms one 50 ms timer. libuv
counts that timer from its own clock: when the loop reaches
`epoll_pwait`, it passes what is left of the 50 ms as the timeout. If the
cell loses its CPU for 50 ms between arming the timer and that call, the
timeout is 0, the call never blocks, the timer fires, and the cell prints
its answer. `Host::run_to_pause` never sees the cell wait, so no host,
however it schedules, can freeze it at that pause. Earlier fixes closed
other windows of the same pause (`fix-warm-wait-race`, `fix-node-pause`).

The C and Python cells have no such window: their pause is a relative
sleep (`nanosleep`, `time.sleep`), whose time starts at the call itself,
so the call always blocks.

## What Changes

- In `wait` mode, `demo.js` repeats its 50 ms timer until its copy
  generation (`/run/rhizo/generation`) changes. Every copy of a cell
  changes it: a resume, a fork and a cell made from a template. A host
  that comes late then costs the script one more turn of the loop, and
  the cell still pauses after `warm`, however late the host is. A copy
  finishes the timer it was frozen in, then sees its new generation and
  answers, as before. The test still freezes Node.js in the middle of a
  timer.

### Out of scope

- The host's side of the pause (`run_to_pause`), unchanged.
- Runs without `wait`: the Linux reference runs (`xtask/src/differential.rs`,
  `bench/host/linux_node.c`) and cold runs pass no `wait`, and outside a
  cell `generation()` is always `null`, so they must not.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `workloads`: a program whose pause is a timer counted from its own
  clock keeps pausing until it is a copy, so a host late by the whole
  timer still freezes it there.

## Impact

- `cells/node/demo.js` only. No kernel code changes, and no count or
  benchmark figure moves: a copy waits for the rest of the one timer it
  was frozen in, as before.
