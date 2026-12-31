# Design: count-signals

## D1. The sender pays
The table of notices keeps the cell that sent each beside it (0 for the host's),
and a notice stays as it is. The host posts each one inside `Host::costing` of that cell, as
it answers a request (`count-answers`, D1 and D2): no slice, to its domain, the
caps above it and its CPU-time limit.

- **What is in it.** Taking the target out of the scheduler, giving it its tables
  if it was parked, the record, and filing it again; for a `SIGKILL`, its end if
  it is a root (that of a child is its parent's: `count-ends`, D2).
  What its handler does is the target's own time.
- **Notices that coalesce** are one work: the last sender pays it, whose number
  the handler sees too.
- **A signal of the host's** is charged to nobody.
- **Not in a snapshot.** A notice held for a suspended cell is posted by the
  resume, which its asker pays for; who sent it is not kept.

## D2. Cost
Two readings of the clock and one charge for each notice between cells. A signal
a cell sends itself is posted in its own call and pays nothing more.
`signal.rtt_insns` goes from 19,308 to 19,552, and `signal.rtt_ns` on real
machines from 3,317 to 3,396 ns, +2.45 % (95 % range +2.15 to +2.74; 112 pairs
of boots, AMD EPYC 9V74 and Intel Xeon 6975P-C, run 52940961082).
