# Refuse a change of the tree whose shares have no memory

## Why

While cells share the CPUs by weight, every cell that enters, moves or
leaves has the kernel compute each cell's share again, in tables of its own
heap that grow with the number of cells. Nothing checked that there was
memory for them. With 17,000 cells or more on a host whose cells hold all
the memory they may take, the next growth panicked the kernel, and a cell
with a budget for children reaches it with one request to move or promote a
child. The run queues and the list of sleepers grew the same way.

## What Changes

- What a change of the tree needs of the scheduler is reserved before the
  tree changes, and the change is refused as it is for any other lack of
  memory (`ENOMEM`), nothing changed.
- Room for every live cell in each CPU's run queue and in the list of
  sleepers is part of that: queueing a cell never needs memory.
- A cell's end cannot be refused. Without memory the cells that stay keep
  their shares, a promoted cell its part of the domain it left and every
  CPU cap above it, and the kernel tries again at every end and
  after 100 ms, then less often down to once a second, until it has done it.

## Impact

- `rhizo-sched` (`Fair`, `Scheduler`), `kernel/src/cell/{shares,tree,host}.rs`.
- Memory per live cell: 24 bytes per CPU's queue, 24 among the sleepers and
  32 to 64 for its hint; while cells share by weight, 16 bytes per CPU more.
  Tables double, so up to twice that.
