# Design

## D1. Each CPU charges its own stint

`Shared::taken[cpu]` already holds when `cpu` took or joined the cell. In
`leave_gang`, under the host's lock it takes anyway, a CPU that is not the
last one charges `now - taken[cpu]` to the cell, through the same
`Scheduler::charge` as any slice. The last CPU goes on to `give_back`,
which charges its stint as today. Every CPU is charged once.

- **Weights.** The charge moves the cell's and its domain's virtual time
  by the time all its CPUs used. A CPU joins a gang only when no cell is
  runnable, so a gang's extra CPUs never delay another cell by more than
  the slice they are in; with D1 the domain also pays for them when it
  next competes.
- **The longest slice** that the domains' finishing times count
  (`fix-fair-bound`) stays one CPU's slice: stints are charged one by
  one, never added up.
- **CPU time quota.** Unchanged: `run_gang` adds each CPU's stint to the
  cell's `cpu_ns` before the CPU leaves.

Rejected: one charge by the last CPU of the sum of the stints. A gang
whose CPUs take turns at leaving never has a last one, so its cap would
never be checked.

## D2. A gang past its cap takes no more CPUs

A charge that uses up a cap marks the capped node until its period ends
and puts its queued cells to sleep. A gang is in no queue, so without more
it would go on: a CPU that left joins it again at once.

- `join` skips a gang whose cell a used-up cap holds
  (`Scheduler::held(key)`, which asks the share).
- `next_wake` skips the deadlines of such gangs. An idle CPU would
  otherwise find a deadline that has passed, join nothing, and look again
  without ever waiting.
- The CPUs still in the gang leave at the end of their slices. The last
  one gives the cell back, and `file` puts it to sleep until the period
  ends, as it does with any held cell. That sleep is what wakes it.

**Overshoot.** A subtree goes past its cap by at most one slice for each
CPU that runs it when the cap is used up, per period. A slice is at most
two timer ticks (20 ms). This is the bound D23 of `add-cell-hierarchy`
gives for cells on several CPUs; a gang now has the same one.

If the period ends while a CPU is still in its slice, the others join
again only once that CPU has given the cell back: the gang runs on one CPU
for at most the rest of that slice.

Rejected: interrupting the gang's other CPUs when the cap is used up. It
would shorten the overshoot of gangs only, at the cost of an interrupt per
CPU and period; cells on several CPUs do not get it either.

## D3. The last slice of a cell that ends

`give_back` charges the cell when it ended too, before it records the end.
The scheduler knows the cell until the host settles its end, and what is
charged stays with its domain and its capped ancestors. A cap used up this
way holds the subtree's other cells as in D2.

## D4. Cost

| Where | Round robin | By weight |
|---|---|---|
| Slice of a cell on one CPU | nothing | nothing |
| Cell that ends | one test | one charge |
| CPU leaving a gang, not the last | one test | one charge and one clock read |
| CPU looking for a gang to join | one test | one lookup per gang that offers a thread |

One charge is about 160 instructions with the cell's requeue included
(D23 of `add-cell-hierarchy`); a cap adds a binary search per capped
ancestor. All of it is under the host's lock, which both paths take today.
The gated counts `cell.switch_insns`, `cell.switch_domains_insns` and
`cell.run_insns` cover the paths of cells on one CPU; the pull request
states them before and after.

## Tests

- In-kernel, four CPUs, `cpu_cap_holds_a_gang`: a cell capped at 0.25 CPU
  spins with four threads for 1 s. Its CPU time, which `cpu_ns` counts on
  every CPU, is at most 25 % of a CPU plus one slice per CPU and period.
  On one CPU the same test checks the bound for one CPU.
- In-kernel, `an_ended_cell_is_charged`: a cell that spins and exits
  within a slice, under an idle parent, moves the CPU time charged to its
  domain.
- Host, `rhizo-sched`: an entry under a used-up cap is held although it is
  in no queue, and no longer once the period ended; a held gang is not
  joined and its deadline wakes nobody.
