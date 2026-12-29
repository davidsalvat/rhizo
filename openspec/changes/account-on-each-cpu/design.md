# Design

## D1. The parts of a weight

A cell *counts* on a CPU from the moment it joins that CPU's queue until it is
taken and does not come back: while it is queued, and while it runs. One taken
by a CPU with an empty queue counts where it was queued until it is put back.

The part of a domain's weight on a CPU is the sum of the shares of its cells
that count there, over the sum for all its cells that count. It is set anew on
every CPU at once when a cell of the domain begins to count, stops or changes
CPU, so no part is ever of another moment than the rest. A cell that runs and
goes back to the same queue changes nothing.

Parts are whole numbers, 65,536 for a weight of 1. A domain with a cell on a CPU
has at least one there, and the parts never add up to more than the weight: each
is one, and its fraction, rounded down, of the weight less one for each CPU. A
domain on one CPU has its whole weight there.

A CPU's *load* is the sum of the parts there. Its clock goes on by the time it
ran over its load: it runs at the rate of the weights that count there, also
after one leaves.

## D2. An account on each CPU

On each CPU a domain has the virtual time of the CPU time its cells used there,
over its part. A charge counts on the CPU where the cell counts, and only there.
Each CPU chooses by its own accounts and its own clock, as before: of those not
past the clock, the one that would finish a slice first.

So each CPU is a fair queue by itself. While a cell waits in a queue, its domain
has a part there that nothing it uses elsewhere takes away.

When a part changes, what the domain is ahead of the clock by, or behind it,
stays the same as CPU time, not as virtual time.

**Rejected: one account for all CPUs**, compared with the clock of each. The
clocks go on by what each CPU runs, and the account by the sum, so the cells of
one domain on two CPUs hold each other back.

## D3. When a part goes and comes back

The rule for the cells of a domain (`start-at-the-clock`), one level up. When
the last of a domain's cells on a CPU stops counting there, the domain keeps

- what it was **ahead** of the clock by, which the clock then runs off;
- what it was **behind** by, a slice at most, which does not grow meanwhile.

When a cell of it comes again, it starts that far from the clock. If the domain
left the CPU it last ran on as well, what it was ahead or behind by there comes
along, and is taken off there. If it has cells there still, those go on paying.

So a cell that sleeps and wakes by turns, or goes from CPU to CPU, buys its
domain nothing.

## D4. One CPU that steps through every queue

`next_oldest` chooses among the accounts in all the queues. The parts of a
domain add up to its weight there too. The clocks of all the queues go on as
one, by the load of all of them.

## D5. What stays one for the machine

A CPU cap counts what all cells under its node used on every CPU, as before. A
cell a cap holds is in no queue and has no part.

A cell whose threads run on several CPUs counts once, where it was taken from.
What its threads use on other CPUs is charged to that account.

## D6. What this does not say

Queues are filled by the number of cells, not by their weights, and each CPU
shares only what its own queue holds. The bound across CPUs is therefore loose:
two fifths of what a cell is due, for domains of one weight with two to five
cells each. Filling the queues by weight is a change of its own.

## D7. Cost

A switch in which no cell begins or stops counting does as much as before. When
a cell sleeps or wakes, the parts of its domain are set anew: one step for each
CPU its cells count on, under the scheduler's lock. Round robin is not touched.
