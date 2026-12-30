# Spread cells over the CPUs by weight

## Why

While cells share the CPUs by weight, each CPU shares its own time among the
cells in its queue (`account-on-each-cpu`). What a cell gets is then as good as
the way the queues are filled. A queue with as many cells as another can hold
many times its weight, so the queues have to be filled by weight.

## What changes

- A cell goes to the queue of the CPU with the least load, as it comes and, if
  its own CPU has much more, as it goes back or wakes.
- Where no way to fill the queues is even, cells take turns on the CPUs that
  give more for a weight.
- What a cell is owed goes along with it.
- Once one domain alone has had work for a while, its cells go by the length of
  the queues, as they did.
- While all weigh the same (round robin), nothing changes.

## Impact

- Spec: `scheduling`.
- Code: `rhizo-sched`. Neither the kernel nor any format or protocol changes.
