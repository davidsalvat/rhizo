# Design: bound-request-looks

## D1. The bound: a tenth of a slice, checked after each request

The boot CPU looks at requests between slices of 10 ms (`SLICE_NS`). With
1 ms, cells that ask without end take at most about a tenth of its time from
the cells it runs. The clock is read before the first request and after each
one, so at least one is always answered.

## D2. Turns

`take_request` moves an asker behind the others once a request of it is taken,
and that order stays between looks. A look that stops early changes nobody's
turn: a cell that asks once waits for at most one request of each other asker.

## D3. What the bound cannot cover: one request

A look lasts up to 1 ms and one request more. One request waits for the CPU
that runs the asker to leave its system call, once for each time the host
needs the cell (a channel: once, to charge its room). That is short on a CPU
that runs, and as long as the machine takes to run it on one that does not:
about 350 ms a request were measured under TCG at a load of 22.

Two ways to remove the wait were looked at. Neither is small.

- *Charge without taking the cell.* The meter lives in the cell's record,
  which the CPU running it holds alone, and its counts are not atomic. It
  would have to be shared, on the path of every page fault.
- *Answer the interruption while waiting for a lock.* The wait is inside a
  system call that holds the cell's record, so there is nothing to give back.

Charging the room in the asker's own `sendmsg` would avoid the wait for
channels. It needs a refund for refused requests, and is left for a change of
its own (task 2.1).
