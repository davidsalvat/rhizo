# Design: count-signals

## D1. The sender pays
The table of notices keeps the cell that sent each beside it (0 for the host's),
and a notice stays as it is. The host posts each one inside `Host::costing` of that cell, as
it answers a request (`count-answers`, D1 and D2): no slice, to its domain, the
caps above it and its CPU-time limit.

- **What is in it.** Taking the target out of the scheduler, giving it its tables
  if it was parked, the record, and filing it again; for a `SIGKILL`, its end.
  What its handler does is the target's own time.
- **Notices that coalesce** are one work: the last sender pays it, whose number
  the handler sees too.
- **A sender that ended** before the post, or a signal of the host's: nobody pays.
- **Not in a snapshot.** A notice held for a suspended cell is posted by the
  resume, which its asker pays for; who sent it is not kept.

## D2. Cost
Two readings of the clock and one charge for each notice between cells. A signal
a cell sends itself is posted in its own call and pays nothing more.
