# Design

## D1: the record

A capped node keeps, as today, the period of its last charge, the time used and
the time it is held until. Only two rules change. For a slice that ran from `a`
to `b` in a node with budget B per period:

1. For each period begun since the last charge, up to the one of `a`, `used`
   goes down by B, not below zero. Then the slice is added. Then `used` goes
   down by B for each period begun between `a` and `b`, not below zero.
2. If `used >= B`, the node is held until period `now + used / B` begins
   (whole division), when it is under its budget again.

The first rule splits at the slice's start, because the periods a slice spans
are its own to spend. Charged whole at its end instead, slices of 100 ms under
a cap of 0.5 on one CPU got 0.33 in the simulation.

A slice that ends while the node is held (another CPU's) adds to the debt and
moves the end of the stop further. The entries asleep until the old time wake
and are held again: at most one more wake-up each per CPU.

Over any time T the subtree uses at most `cap * T + B` plus the slices in
progress at the end of T, one per CPU.

## D2: every level its own

Each capped ancestor of the cell is charged and has its own record, as today. A
cell runs when none of them holds it. A child's debt is not its parent's: the
parent was charged the same time.

## D3: nothing sheds it

Only the host sets a cap (`run`, `reparent`). A cell's requests carry none, so
no cell can change its own or a child's.

| What happens | The debt |
|---|---|
| A new value of the cap | Kept in nanoseconds, and the end of the stop is computed again with the new budget. Lower, then higher again: the same debt |
| The cap is removed | Gone, with the cap: the host's decision |
| The capped cell moves (`reparent`) | Kept: its identifier stays |
| Its children end or move out | Kept: the record is the capped cell's. A child the host moves out from under the cap leaves the debt behind and runs at once: the host's decision |
| Suspend and resume, a load in place | Moves to the new identifier. While suspended, time passes and pays it as if it slept |
| Written to a file and loaded | Not carried. Only the host loads files, so no cell gains by it |
| A host fork of the capped cell | The copy starts with none and has a cap of its own, as today |
| The capped cell ends, promoting children | Each kept child gets its even part of the debt, as it gets its even part of the cap (`bound-promotion` D3), or keeps what it owes itself if that is more. Without memory for the child's record it owes nothing yet |
| Its parent ends it and makes it again | Cannot be used: see below |

**Ended and made again.** Suppose a parent without a cap has a child the host
capped. The parent can end it and make another. The new child has no cap at
all, because a request carries none, so there is no cap left to dodge. That is
so today, with or without a debt: a cap that must hold against the parent has
to be the parent's, and there it counts every child, ended ones too.

## D4: the stop ends at once when it must

A held cell sleeps, as today. A kill, a suspend, and a signal that ends the
cell do not wait for the end of the stop.

## D5: how long a stop can be

A debt of 100 ms under a cap of 0.05 is 2 s without running: the time those
100 ms are worth. With calls of 100 ms on 4 CPUs at once it reached 7.9 s in
the simulation. Such calls end with `bound-long-calls`. To whoever watches the
cell it must not look like a hang, so `rhizo ps` is to say it (second pull
request).

Time the host takes from a virtual CPU in the middle of a slice is owed like
time used: the kernel cannot tell them apart yet. A ceiling that forgives it
waits until the longest stretch a cell can cause is bounded.

## D6: cost

A slice of a cell with no cap above it runs the same instructions. A capped
one pays two comparisons more, and, where a period changed, one division for
each capped level. To be counted before and after.
