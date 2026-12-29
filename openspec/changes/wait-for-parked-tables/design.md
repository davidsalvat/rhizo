# Design

## D1. Refused its tables, a cell waits

What woke a parked cell is in its records or where it will look again: a
deadline stays passed, a socket stays ready, a signal is kept. So refused its
tables, it goes back parked and tries again later; nothing is lost. A signal
whose default action ends it still ends it, with no tables.

A cell with a memory limit is not refused for its own limit: the tables it gave
back are set aside for it, and building them again asks no limit. It runs on
with memory full.

## D2. Tries take turns

Each refused cell gets the time of its next try (`park::next_try`): 10 ms from
now or later, and 100 us after the last one given. They are handed out in the
order cells are refused, so that:

- none is passed over: `n` cells each try once in `n` times 100 us, or every
  10 ms for less than 100;
- they do not all wake when memory comes back, but one after the other;
- tries that run late, with the CPUs busy, may follow one another closer, one
  for each cell at most: what they take over time does not grow;
- a signal or a socket does not bring a try forward, nor move another cell's.

The first try, as the cell wakes, takes tables until memory refuses one and
gives them back. Each later one asks first whether memory holds all the tables
of the cell, and builds none if not: about 1,500 instructions whatever the
cell's size, where building some took 12,000 for a small one. Ten thousand
tries a second are 15 million instructions a second, about 0.5 % of a 3 GHz CPU
at one instruction a cycle (reckoned, not timed).

A program can become unused while a cell waits, and then only a drop frees its
memory. So each try may drop what is kept loaded, by the rule for every request:
only if that makes up for all the cell lacks, and no more than that
(`drop-only-what-serves`). A look through it that finds too little is repeated
for a cell that waits after a second at the earliest, whichever cell it is.
Others may load and end programs all the time, and at up to 10,000 tries a
second each could look again. The second does not hold up:

- a cell that lacks no more than the last look found;
- a cell after a drop that served another: only a look in vain starts it;
- a cell with a limit, whose tables are set aside.

If another CPU takes the memory that a try found, the cell waits for its next.

A cell woken while memory is free gets its tables at once, as before.

## D3. Who pays

A try is a slice of the cell that tries: charged to its share by weight, to
the CPU caps above it and to its CPU time limit, if they are on. Between its
tries it takes no CPU. Without any of those, tries of all cells together are
bounded by D2.

## D4. When only the host frees memory

A cell without a memory limit has nothing set aside. If all of them are parked
and refused, none runs, so none frees memory: they wait until the host does,
by ending a cell. Cells with a limit go on, and the host works on parked cells
without their tables: it lists them, sees what they use and ends them.

The kernel writes on its console how many cells wait and that ending a cell
frees its memory: once a second at most, and only when the number changed, so a
standstill of days is one line. It does not advise a suspend: that keeps the
cell's memory in the kernel, and one of a parked cell needs its tables, so it
is refused then. An audit record would tell the host's log too; it needs a kind
of its own in the control protocol, so it waits for a version of it.

**Not done: ending one of them at a standstill.** The kernel could end a cell
when none can run, say the largest without a limit. A cell could then bring
about another's end by holding memory, and which one goes would be the kernel's
choice instead of the operator's, who gives a limit to the cells that must go
on. To be decided if a real case turns up.
