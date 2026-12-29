# Design

Only while cells share the CPUs by weight. The *load* of a CPU is the sum of the
parts of weights there (`account-on-each-cpu`, D1). It is exact at any moment: a
cell that runs counts until it does not come back, so a domain cannot make a CPU
seem lighter or heavier than it is.

## D1. Where a cell goes

A cell that comes (new, resumed, forked, moved) joins the least loaded CPU of
those it may use.

One that goes back after a slice, or wakes, stays on the CPU that has it unless

1. the least loaded CPU, with the cell, would have less than half of the load
   here. It goes there. With "less" for "less than half", it would soon go
   back, and always the same cells would have the best CPUs.
2. or this CPU is more than eight slices behind another in *pace*, the CPU time
   given over the load it was given to, and has more load than that one. The
   cell goes there. So three cells on two CPUs take turns at being alone. The
   cell that came last for this stays where it is, and one alone on its CPU does
   too.

A cell with more weight than a CPU is worth holds its CPU, and those that wait
there would never have a reason to go: they do not run. So when a cell goes back
to a CPU that has more than the least loaded one by an eighth of the mean, one
that waits there goes to the least loaded, by rule 1. One look at one cell for
each slice, never a walk of the queue.

An idle CPU needs no rule: it takes a waiting cell from any queue itself, as it
does in round robin. So no CPU idles while a cell that may run there waits.

## D2. When it looks

A CPU counts the time it runs cells. Each time another 0.5 ms has gone by, those
that go to its queue look for a better CPU, until the next cell has run there.

The time is the CPU's, not a cell's: many cells that each run a few microseconds
make it look as often as one that runs for long.

A cell that wakes just after a look, on a CPU whose cell has begun a slice, joins
that queue without a look. It is looked at when that slice ends, 10 ms later at
most, as the CPU has run for more than 0.5 ms then: the one that ran looks, and
hands one that waits over (D1). Several that wait there go one for each slice.

## D3. Pace

The pace of a CPU goes on with its clock, but for the steps in which the clock
jumps to a domain ahead of it: no CPU time was given for those. A CPU without
load has no pace: none goes to it for that reason. When it has load again, it
counts as no more than sixteen slices behind the furthest, whatever it was. The
same holds for the CPU of a cell due more than a whole CPU, which falls behind
for good.

## D4. What goes along

A cell that always has work and changes CPU takes along the CPU time it is owed
or owes, in its domain and as its part of what its domain is owed there. What
the other cells of its domain are owed stays the same on both CPUs. Without
this, a small cell would lose a little each time, and always the same way, as it
changes CPU just before its turn. A cell that slept starts as before
(`account-on-each-cpu`, D3).

## D5. What does not count, and what a cell may not use

- **CPU sets.** The CPUs of a set are all that its cells look at, and the loads
  and the mean are of those only. A cell on a CPU outside its set goes to the
  least loaded one inside, at once.
- **Caps.** A cell that a cap holds is in no queue and has no part: it weighs
  nothing until its period ends.
- **Threads on several CPUs.** A cell whose threads run on several CPUs is in no
  queue. It counts once, on the CPU that took it, and nobody moves it.

## D6. The bounds

**Between cells.** Each cell that always has work gets at least three quarters of
its due, whatever the weights and however the cells came. One due a whole CPU
gets 95 % of it. This holds between roots and inside a domain alike.

**The longest wait**, in slices of a cell's due, while the set of cells does not
change. By rule 1 a queue holds at most twice the least load and twice the cell's
own, and the least load is no more than the mean: 2, and 2 more at most. The
slice that runs as it queues is 1. Its domain's turn may go to another cell of
the domain once: 1. A change of CPU puts it behind the slice that runs there: 1.
Seven in all. The eight slices of rule 2 add nothing to a wait: they are CPU time
that one CPU gave less than another, and D4 keeps each cell's account.

**Changes of CPU.** A cell that wakes takes no CPU from the one that runs. It
goes elsewhere only by D1, at a look, and only where there is far less. What
sleeps and wakes over and over can change the loads by its own weight and no
more, and a CPU looks at most once for each 0.5 ms it runs. So it cannot drive
others from CPU to CPU, and their caches with them.

## D7. Cost

- Round robin: nothing.
- A switch by weight in which the CPU does not look: as before.
- A look: one step for each CPU, under the scheduler's lock, at most once for
  each 0.5 ms that a CPU runs cells.
- A sleep and a wake by weight: some tens of instructions, for the pace, for a
  CPU left without load, and for the test whether it is time to look. The look is
  paid at the look.
- A change of CPU: the domain's parts are set anew, as when a cell sleeps.
