# Design

## D1. The time between two slices goes to the cell that comes in

Between two slices a CPU files the cell that left, wakes a CPU if it must,
and takes the next cell. There are two ways to give that time to a cell:

- **To the cell that left.** It is the one filed. But it is in a queue by the
  time the work is over, maybe already running on another CPU, so counting it
  there means finding the cell again.
- **To the cell that comes in.** Its slice simply starts earlier. Nothing is
  looked up, and no clock is read that was not read before.

The fear with the second is that a cell of very short slices makes its
neighbours pay for it. It does not: every slice has one gap before it and one
after it, so a cell pays for as many gaps either way, and the gaps are alike.
A cell that spins next to one of very short slices, KVM, release-like build,
mean per slice in ns (the slice itself is 17 to 20 ms):

| Machine | CPUs | Filing before its slices | Filing after them |
|---|---|---|---|
| Xeon 6975P | 1 | 109 to 144 | 71 to 133 |
| Xeon 6975P | 4 | 222 to 594 | 238 to 608 |
| EPYC 7763 | 1 | 174 to 283 | 152 to 280 |
| EPYC 7763 | 4 | 154 to 310 | 171 to 307 |
| EPYC 9V74 | 1 | 255 to 579 | 387 to 631 |
| EPYC 9V74 | 4 | 171 to 273 | 194 to 331 |

So the time goes to the cell that comes in.

## D2. At most 20 us

On the boot CPU the host works between slices: it polls the network card,
looks at cells that ended, answers requests. The clock is not read again after
the filing, which would cost each switch about 10 ns, so that work cannot be
told apart. It is bounded instead: a slice starts at most 20 us (`GAP_NS`)
before its cell was taken. Filing and taking took under 5 us on average in
every case measured, and 20 us is 0.2 % of the shortest full slice (10 ms).
The end of a large cell, which can take milliseconds, is bounded the same way.

A longer gap counts 20 us, not nothing. It is long because of the host's work,
or because of a cell's: many cells to wake, a CPU to interrupt. The two cannot
be told apart without that second read of the clock, and if long gaps were
free, a cell of 1 us slices that made each gap pass 20 us would pay for none of
them, which is what this change ends. The cell that comes in pays at most
0.2 % of a full slice for it. The same holds for the first slice of a run,
whose CPU last ran a cell in the run before.

What an idle CPU does before it takes a cell is not counted: the end of the
last slice is forgotten when a CPU finds nothing to run.

A slice nobody counted leaves no end behind, so the next one starts when its
cell is taken.

## D3. The clock is read where it already was

The end of a slice is kept when something counts it: a quota, or sharing by
weight. While cells share by turns, a cell without a quota reads no clock when
it is put back, as before. After a slice nobody counted, the next one starts when
its cell is taken: a cell with a quota that runs in turns with cells without
one is charged its slices, not the gaps.

Nothing forgets the end of an uncounted slice, as nothing needs to: taking a
cell moves what the slice before left aside, which is the end of that slice
only if it was counted. Forgetting it as the slice ended was tried first. It
cost every switch registers, or, done only where a quota had counted a slice, 40
instructions per uncounted slice from the first quota on.

The start is worked out where the end is read. On x86_64 a switch by turns costs
what it did and one by weight seven instructions more.

With both a quota and weights, the end is read once, for the quota, and the
shares use it: the two count the same, with one clock read less than before.

## D4. Several threads

A CPU that runs a thread of a cell with several counts from when it took the
cell, too, as it leaves the gang. A cell whose first new thread turns its slice
into a gang (`Back::Share`) is not counted before that, so nothing may skip the
count: `start_gang` has one way out, `run_gang`, and that has one too, which
counts the slice whether or not it ran a thread.

`add-signals` counts what filing a cell with several threads looks at against
its quota, with its next slice. That work comes after the quota read the end of
the slice, so the end moves: read again after the looks, for the quota and the
shares alike.
