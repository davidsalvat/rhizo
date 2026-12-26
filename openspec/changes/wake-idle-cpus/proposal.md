# Change: wake-idle-cpus

## Why
When several cells are due at the same moment, only one of them is sure to
run at once, whatever CPUs idle. The CPU whose timer covers the deadline
makes them all runnable, takes one and tells nobody of the others. They wait
until that cell stops or its slice ends, up to 10 ms later and longer with a
long system call. Cells may be due together when they sleep to the same
moment, or when the period of a cap that holds several of them ends.

It is not a wake-up lost for good: a CPU that gives a cell back wakes an idle
one when it leaves another cell runnable.

## What changes
- A CPU that takes a cell, and whose look at the sleepers made several
  runnable, wakes one idle CPU for each cell beyond the first.
- With exclusive CPU sets nothing changes: a CPU that looks for work there
  already wakes one of each class that has some.

## What does not
Waking an idle CPU whenever a cell is left runnable was measured first, on
six machines: two pairs of cells that talk over a channel took 41 to 58 %
longer, and waves of 2, 3 and 8 short cells up to 58 %. What was left was
often shorter than a wake-up. So a cell left runnable in another way (several
placed by the host, several woken by one look at the sockets) may still wait,
up to a slice, for the CPU that took the one before it.

## Impact
- Spec: `multi-core` (one requirement added).
- Code: `kernel/src/cell/sched.rs` (`cover`, called only while a CPU idles or
  holds a timer), `rhizo-sched` (`arrivals`).
