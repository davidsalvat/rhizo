# Design: count-answers

## D1. Who pays, and how
Each request is answered inside `Host::costing`, which reads the clock before
and after and charges the cell that asked as a slice is charged: its domain by
weight, every cap above it, and its CPU-time limit. The time the kernel waits
for another CPU to let go of a cell is part of it.

- **No slice.** The scheduler orders domains by when each would end its next
  slice, and takes the longest slice so far for that. A request is not one:
  its time is paid (`Scheduler::charge_work`), but however long it took, the
  other domains wait no longer for their next slices.
- **Past a cap.** The requests a cell sent are still answered, at most the 64
  that fit its queue, and what they took is owed as a slice's overrun is
  (`owe-cap-overrun`). The cap is the subtree's, so the cells below stop with
  it; the cells above, which did not ask, do not.
- **Past its limit.** The cell's next slice ends it.
- **A cell that ends meanwhile.** The charge comes before the kernel looks at
  what ended, so its domain and its caps pay.
- **A family of processes.** A request is the lead's, and the lead pays.
- **Ends.** What the kernel does about cells that ended, between two requests,
  counts for none.

## D2. One work, one payer
Work for a cell may hold work for another: a parent that approves a module's
`add` has it made for the cell that asked. The inner work is charged to its
cell, and the outer charge leaves it out (`Host::paid`). A move's
copies stay charged where they are made, also when the kernel is asked for the
move in another way; a request's outer charge leaves them out too.

## D3. Cost
One more reading of the clock and one charge for each request. The look's own
bound of time (`SERVE_NS`) uses the reading that ends the request.
