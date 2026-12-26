# Change: owe-cap-overrun

## Why
A CPU cap bounds what a subtree uses in each period of 100 ms, but a slice in
progress when the cap is used up runs to its end, and the next period starts
from zero. What was used past the cap is never paid back, so over any longer
time a subtree gets its cap plus one slice per CPU and period. The smaller the
cap and the more the CPUs, the worse: a cap of 0.05 on 4 CPUs gives about 0.4.
A slice that stretches (a long system call, a host that takes the virtual CPU
away) adds its whole length.

Simulation of the rule with 8 busy cells for 100 s, not a measurement of the
kernel. "Stretched": one slice in ten lasts up to 40 ms more.

| CPUs | Cap | Today, 10 ms slices | Today, stretched | With the debt, both | Longest stop, 10 ms / stretched |
|---|---|---|---|---|---|
| 1 | 0.5 | 0.50 | 0.55 | 0.50 | 50 / 90 ms |
| 1 | 0.05 | 0.10 | 0.12 | 0.05 | 0.19 / 1.0 s |
| 2 | 0.5 | 0.60 | 0.70 | 0.50 | 70 / 160 ms |
| 2 | 0.05 | 0.20 | 0.24 | 0.05 | 0.39 / 1.2 s |
| 4 | 0.5 | 0.80 | 0.95 | 0.50 | 80 / 260 ms |
| 4 | 0.05 | 0.40 | 0.47 | 0.05 | 0.79 / 1.6 s |

## What changes
- What a capped subtree uses past its cap is owed: it waits as many periods as
  its budget needs to pay it. Nothing is forgiven, and time not used gives no
  credit.
- The debt follows the capped cell through suspend and resume, a load in
  place, a move and a new value of the cap. When a capped cell ends and leaves
  promoted children, they take its debt in the same parts as its cap.

## Not in this change
- A ceiling on the debt (part 2). It needs the bound on long calls
  (`bound-long-calls`, #619) to be in the code.
- `rhizo ps` showing that a cap holds a cell, and until when: a second pull
  request, as it needs a protocol version.
- Time the scheduler does not count (#662), which goes first.

## Impact
- Spec: `cell-hierarchy`, "CPU caps per subtree".
- Code: `crates/rhizo-sched/src/fair.rs` (the cap's record), and where a cell
  gets a new identifier or a capped cell ends in `kernel/src/cell`.
