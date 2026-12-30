# Design: pick domains from a tree

## D1. One tree per CPU

The rule (WF2Q+) is: of the domains whose virtual time has not passed the CPU's
clock, the one that would finish a slice first; with none, the one least past
the clock, and the clock goes to it.

So the tree is ordered by virtual time, and each node knows which domain at or
below it finishes first. A pick goes down once, from the root towards the
clock: at each node before it, the node and all that is on its left may run, and
the first of those to finish is known; it goes on to the right. If nothing may
run, it ended at the leftmost, which is the one least past the clock.

It is an AVL tree in one vector of nodes, beside the CPU's clock and at the
place of their domains
(`learn-what-changed`), so a domain finds its node without a search and nothing
is allocated one by one. The list of the domains present on the CPU stays: a CPU
that hands cells over looks at some of them, and one that steps through every
queue at all.

## D2. No key out of date

What moves a domain's virtual time on a CPU, or the part of its weight there,
takes it out of that CPU's tree and puts it back at once, in steps that grow
with the logarithm of the domains there: a charge, a cell that comes or leaves,
another weight.

While no CPU has a tree, a charge tests one number, as before for the longest
slice; that number is 0 while there is a tree.

A domain whose last queued cell runs stays in the tree until the next pick,
since most often the cell comes back.

## D3. No step that moves all

The clock going on moves nothing: which domains may run is found on the way
down. So a turn is bounded whatever the times are, all of them equal included
(`a_turn_looks_at_a_few_domains`).

Two heaps, one of the domains that may run and one of the others, were built and
measured first. They are as quick in a normal turn, but when many times coincide
one pick moves them all from one to the other, dearer than looking at each.

A longer slice than any before (D4) and learning every queue
(`learn-what-changed`) do not make the trees again: they forget them, and each
CPU's next pick makes its own at once from its sorted domains. So no CPU waits
for the trees of the others.

## D4. A rounding, and ties

**The longest slice.** Every finishing time counts the longest slice charged so
far, so a longer one changes them all. It could grow by a nanosecond at a time;
now it is rounded up to four bits after the first, so it grows at most sixteen
times for each doubling. A finishing time then counts up to a sixteenth of the
longest slice more than before, divided by the domain's weight. Two domains
change places only if their finishing times were closer than a sixteenth of the
longest slice over the lesser weight. The bound of a domain's part follows the
slice counted: a sixteenth wider at most.

**Ties.** Of domains that would finish at the same time, a list takes the one it
finds first and a tree any. Neither order was promised: domains leave a list by
the last one taking their place.

## D5. Few domains

Looking at each is quicker while they are few: the two cross between 60 and 70
by the counts, so the limit is 64. A CPU goes back to a list below 32, so that a
few that come and go do not turn it over each time.

## D6. Memory

The room of each CPU's tree is taken with the domain's lanes (`Fair::room`),
before anything changes: a domain is refused and never half made. So is that of
the one list in which the domains of a CPU are sorted.
