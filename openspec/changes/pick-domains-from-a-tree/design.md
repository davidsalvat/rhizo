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

Ties go as in the list: by the order in which the domains got work on this CPU;
of those equally far past the clock, the heaviest first.

It is an AVL tree in one vector of nodes, at the index of their domains, so a
domain finds its node without a search and nothing is allocated one by one.

## D2. No key out of date

A charge on one CPU moves the domain's virtual time on every CPU where it has
work. The charge takes the domain out of the tree of each of those CPUs and puts
it back at once, in steps that grow with the logarithm of the domains there.

While no CPU has a tree, a charge tests one number, as it does today for the
longest slice; that number is 0 while there is a tree.

## D3. No step that moves all

The clock going on moves nothing: which domains may run is found on the way
down. So a turn is bounded whatever the times are, all of them equal included
(`a_turn_looks_at_a_few_domains`).

Two heaps, one of the domains that may run and one of the others, were built and
measured first. They are as quick in a normal turn, but when many times coincide
one pick moves them all from one to the other, dearer than looking at each.

Two things still go over all domains: a longer slice than any before (D4), and
learning the queues again after a change of the tree of cells, as today. For the
second the tree is made from the sorted domains at once. `tree-in-parts` 3.2c
takes it away.

## D4. Two roundings

**The longest slice.** Every finishing time counts the longest slice charged so
far, so a longer one changes them all. It could grow by a nanosecond at a time;
now it is rounded up to four bits after the first, so it grows at most sixteen
times for each doubling. A finishing time then counts up to a sixteenth of the
longest slice more than before, divided by the domain's weight. Two domains
change places only if their finishing times were closer than a sixteenth of the
longest slice over the lesser weight. The bound of a domain's part follows the
slice counted: a sixteenth wider at most.

**Ties past the clock.** Of domains equally far past it, today the one with the
shortest slice over its weight goes first; now the heaviest. That is the same
but where two weights round to one slice.

## D5. Few domains

Looking at each is quicker while they are few: the two cross between 60 and 70
by the counts, so the limit is 64. A CPU goes back to a list below 32, so that a
few that come and go do not turn it over each time.

## D6. Memory

The room of each CPU's tree is taken with the domain's lanes (`Fair::room`),
before anything changes: a domain is refused and never half made.
