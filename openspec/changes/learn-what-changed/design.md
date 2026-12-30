# Design: learn only what changed

## D1. Places that stay

The tables of domains and of cells were vectors sorted by identifier, and what
is queued knew an entry by its index. A new entry moved those after it, so
every index was learnt again.

Now each table is a vector of places and a sorted list of identifiers with the
place of each. A place that an entry leaves goes to a list of free ones. What is
queued keeps the place; the list alone shifts, eight bytes for each entry after.

A place can be used again while something still names it: a cell's queued slot,
or the cell a CPU took last. Both compare the identifier found there with their
own. A domain's place is free only once the change is learnt.

## D2. What a change notes

A cell that comes, leaves, goes to another domain or gets another share is
counted in its domain at once, and its domain is noted. So is a domain with
another weight. Then, before the next turn:

1. Of a domain whose cells changed, each queued cell gets its place in the order
   again, by its account now. One of another domain now enters that one's
   order; one that no cell is known for runs first, as before; and one that
   left the domain and came back meanwhile starts there as a new one.
2. The weight of each domain noted is parted anew among the CPUs.
3. A domain without cells leaves the CPUs' lists, and its place is free.

A cap changes nothing here: it is looked up by its node when it is needed.

## D3. When all is learnt again

At first, when cells start to share by weight; and when so many queued cells
leave one by one that looking for each costs more than learning all. Both go
through the same code as before.

The result is the same either way. `lanes_follow_the_queues` compares the two
after one or more steps of its random runs, from the same state: accounts,
parts, loads and the order of each queue.

## D4. Memory

The places, the list of free ones and the domains noted get their room with the
tables (`Fair::room`), before anything changes.
