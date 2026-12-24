# Design: bound-request-looks

## D1. The bound: half a slice, checked after each request

The boot CPU looks at requests between slices of 10 ms (`SLICE_NS`). With
5 ms, and but for D3, cells that ask without end take at most a third of its
time. The clock is read before the first request and after each one, so at
least one is always answered.

A shorter look keeps the host less, but a cell that asks little then waits a
slice more often for its next answer. Measured on KVM (Firecracker, 4 CPUs)
beside a cell that asks without end on each other CPU, all four in turns on
the same machine, 8 machines, 100 runs each: the time of a cell that asks
about 17 times (median and p99, ms), and the longest look (p99, ms).

| Look | Fast machines (3): cell | look | Slower (5): cell | look |
|---|---|---|---|---|
| no bound | 28 to 30, 41 to 75 | 7 to 11 | 115 to 333, 290 to 628 | 117 to 308 |
| 1 ms | 59 to 69, 79 to 111 | 3 to 9 | 103 to 139, 146 to 211 | 14 to 41 |
| 2.5 ms | 30 to 39, 49 to 59 | 5 to 7 | 99 to 127, 133 to 230 | 12 to 42 |
| 5 ms | 29 to 30, 40 to 49 | 6 to 10 | 97 to 139, 161 to 231 | 15 to 40 |

5 ms is the shortest whose cost to that cell is within the noise on every one.

## D2. Turns

`take_request` moves an asker behind the others once a request of it is taken,
and that order stays between looks. A look that stops early changes nobody's
turn: a cell that asks once waits for at most one request of each other asker.

## D3. What the bound cannot cover: one request

A look lasts up to 5 ms and one request more. A request for a channel takes
the asking cell once, to charge its room, and waits for the CPU that runs it
to leave its system call. On KVM, beside three cells that ask for channels
without end, the longest request of a second took 9 to 56 ms at worst on six
machines, and all but about 3 ms of each was that wait: the CPU
itself was not running, or was in a call. Under TCG at a load of 22 a request
took about 350 ms.

The length of a call is the cell's to choose: after a `getrandom` of 32 MiB
one request took 71 to 107 ms. That is an issue of its own (#619).

Two ways to remove the wait were looked at. Neither is small.

- *Charge without taking the cell.* The meter lives in the cell's record,
  which the CPU running it holds alone, and its counts are not atomic. It
  would have to be shared, on the path of every page fault.
- *Answer the interruption while waiting for a lock.* The wait is inside a
  system call that holds the cell's record, so there is nothing to give back.

Charging the room in the asker's own `sendmsg` would avoid the wait for
channels. It needs a refund for refused requests, and is left for a change of
its own (task 2.1).
