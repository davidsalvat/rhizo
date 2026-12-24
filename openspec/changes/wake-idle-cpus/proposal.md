# Change: wake-idle-cpus

## Why
When several cells become runnable at the same moment, only one of them is
sure to run at once, whatever CPUs idle. The CPU whose timer covers the
deadline takes one cell and tells nobody of the others. They wait until that
cell stops or its slice ends, up to 10 ms later and longer with a long system
call. Cells due together are common: copies of a template that sleep the same
time, capped cells at the end of a period, cells woken by one look at the
sockets.

It is not a wake-up lost for good: a CPU that gives a cell back wakes an idle
one when it leaves another cell runnable.

## What changes
- A CPU that takes a cell and leaves others runnable wakes one idle CPU,
  which does the same when it takes one. As many CPUs wake as there are
  cells for, one after the other.
- With exclusive CPU sets nothing changes: a CPU that looks for work there
  already wakes one of each class that has some.

## Impact
- Spec: `multi-core` (one requirement added).
- Code: `kernel/src/cell/sched.rs` (`cover`, called only while a CPU idles or
  holds a timer, so taking a cell on a busy machine costs what it did).
