# Design

## D1. A clock for each domain and CPU

The clock of a domain on a CPU is the virtual time of a cell of it that always
had work there: when a cell taken from that queue runs for `ns`, the clock goes
on by `ns` over the sum of the shares of the cells queued there and its own.

A cell goes by the clock of its *home*, the CPU it was last queued on. After a
slice with none of its domain queued beside it, it is at that clock: it is the
cell that always had work. Otherwise, when it leaves the queue or its slice, it
is ahead of the clock or behind it:

- **Ahead** by what it used and has not waited for yet, by its last slice at
  most (or a nominal one if that was shorter). It can only get further by
  running on because no other could, or because each of the others came after
  the last left, and none of them lost anything by it. While it sleeps the
  clock goes on and it waits this off.
- **Behind** by what it waited for and did not get, by one slice at most. This
  stays as it is while it sleeps.

When it comes back, to its home or another CPU, it starts as far ahead of the
clock there as it still is of its home's, or behind by what it was owed as it
left. A new cell starts at the clock. A new share keeps the distance as CPU
time, not as virtual time.

What a cell is owed is its own: its child, a copy of it, itself resumed or
placed in another domain start at the clock.

A cell that ends takes nothing with it that matters: what it used moved the
clock, and the next one starts there. So it makes no difference whether work is
done by one cell that stays or by many that come one after another, whoever
makes them and however they leave: they end, are suspended and resumed, move,
or take turns.

**Why a cell keeps what it was owed.** An agent of a small share that waits for
its turn, runs for 1 ms and blocks on a pipe has used little of what it waited
for. Started at the clock each time, it would wait for a whole slice's worth
again, and never get its part.

**Rejected: a cell that ends hands what it used to its parent, and a new one
starts no earlier than its parent.** Each way of coming and leaving needs its
own hand-over, a suspended cell has to carry it in its snapshot, and a parent
that starts many short programs pays for them alone.

**Rejected: a new cell starts level with the next one queued.** That one can be
anywhere within a slice of the clock, and there is none in an empty queue.

## D2. What is bounded

On one CPU, a cell that always has work gets its part of its domain's time, by
the shares of the cells that can run at each moment, within one slice for each
of these cells and two more. The distance does not grow with time. It waits, at
its share, no longer than one slice for each cell that can run.

This holds on each CPU by itself, not yet across them: each runs what its own
queue holds, and a cell that comes goes to the shortest queue, whatever the
shares there. On several CPUs the property test holds a cell that always has
work to half of its part among others of the same weight, and to a wait of two
slices more for each CPU. It says nothing of cells of different weights there.

## D3. One CPU that steps through every queue

`next_oldest` picks over all the queues, so there the clocks of a domain go on
as one, by the shares in all of them.

## D4. Range and rounding

A virtual time counts 1 to 2^32 units a nanosecond (the whole of a domain, and
the least share), in 128 bits: at the fastest it wraps after 2^96 ns, over
10^12 years of work.

A charge and the clock are both rounded down, by less than a unit, and the
reciprocals they are multiplied by to 64 bits, by at most one part in 2^32 for
a whole domain and less below. So the clock can go on a little slower or faster
than a cell that keeps its pace, always to the same side. It does not add up:
after each slice a cell is put back to within a slice of the clock, on both
sides, and the cells that stay are compared with one another, not with it.

## D5. Cost

- **Round robin:** nothing.
- **A switch by weight:** the clock goes on with the cell's own charge, and one
  comparison tells whether others of its domain are queued. With others, also a
  sum of shares and one more multiplication; the reciprocal of the sum is kept,
  and divided for again when the sum changes.
- **Memory:** 48 bytes for each domain and CPU and 32 for each cell, within the
  tables made ready before the tree changes.
