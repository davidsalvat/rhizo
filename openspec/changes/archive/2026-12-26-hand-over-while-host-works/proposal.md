# Change: hand-over-while-host-works

## Why
The boot CPU works for the host in a run's stop condition. A cell whose
sleep ends meanwhile may wait until that work is over, whatever CPUs idle:

- The boot CPU held the timer for the cell's deadline, so no other idle CPU
  keeps one. Its timer fires, and the stop condition comes before its next
  look for cells.
- The cell went to sleep in the boot CPU's last slice. A deadline is given a
  timer when a CPU next looks for cells, which it does after the stop
  condition.

The boot CPU also stays among the idle CPUs until it looks again, so a CPU
that has a runnable cell to give away may wake it, and no other.

`multi-core` promises otherwise twice: an idle CPU's timer covers the
earliest deadline while a CPU idles, and a host operation stops no cell it
does not act on. On 4 emulated CPUs a cell that sleeps 1 ms at a time waited
2 s, until an idle CPU looked for free memory to report, or as long as the
test let it (5 s).

## What changes
- The first operation on a cell in a stop condition takes the boot CPU out of
  the idle ones, drops its timer, and wakes an idle CPU if no timer covers
  the earliest deadline.
- Each later operation that takes a cell or puts one back wakes one in the
  same case, and if a cell is runnable, as before.
- The boot CPU counts as idle again once it next looks and finds nothing.

## What does not
A runnable cell stays on the boot CPU's queue through an operation that only
reads a cell in place. Handed over as well, it changed CPU at every pass of a
run whose stop condition reads its output, and the next pass interrupted it
there: on 2 CPUs with a busy network card, a cell that installs a package
did not end in 150 s, against 15 s.

A stop condition that operates on no cell, as most looks, sends no wake-up. It
must not work long: the documentation of `Host::run` says so. Handing over
before each stop condition would wake a CPU each time the boot CPU leaves its
wait.

A cell that sleeps 1 ms at a time and is read at each pass costs somewhat more
wake-ups than before, 54 to 75 in 50 passes against 28 to 56, as another CPU
covers its deadline.

## Impact
- Spec: `multi-core` (a requirement changed).
- Code: `kernel/src/cell/host.rs` (`working`, `hand_over`),
  `kernel/src/cell/sched.rs` (`left_by_host`, `cover_sleepers`).
