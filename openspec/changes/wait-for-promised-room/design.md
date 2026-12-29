# Design

## D1. The wait

`memory::spare` promises memory to a growth, and `memory::spared` ends the
promise once the growth took it. A growth refused looks again when a promise
ends, if the memory free now, less what the kernel keeps, holds it: only
promises are in the way then. Otherwise it is refused at once, as before.

- **It ends.** Who holds a promise takes the heap's lock and the frames' and
  copies the output kept so far, then ends the promise. A waiter holds neither
  lock. If the host stops the other CPU meanwhile, the limit ends the wait.
- **The limit is 200 us.** The longest growth, to 1 MiB, takes some 80 us.
- **Once each time the call runs**, whatever it prints. A long print that
  gives up the CPU between pieces runs again later and may wait again, once,
  before its next piece: after others had the CPU, and never twice in a row.
- **The wait is bounded in every case:** the clock is looked at on every turn.
- **Locks a waiter holds:** its cell's, and `SHARING` if the cell shares
  memory with a fork, whose calls and page faults then wait as long. Never
  the scheduler's, nor the sockets' (D2). Kernels with the in-kernel tests
  assert both where the wait begins.

## D2. Room before the first byte

A print goes out in pieces of 256 bytes, each kept and then sent to the cell's
observers. The first piece sent takes the sockets' lock, which the call keeps
until it ends, so a growth for a later piece would wait under it. So `write`
and `writev` say how much they print before the first piece, and the room is
made then: for all of it, up to the 1 MiB kept of one cell, or else for a
half, a quarter and so on. Growths for later pieces do not wait.

- The room is asked for as any growth: a cell gets no more than by printing,
  and leaves the same part of the kernel's reserve.
- A call that ends short of what it said (a bad address, the end of its time
  slice) gives back what it did not use, if the kernel has the memory to
  spare for the copy that takes; otherwise the room stays.
- The wait for a balloon report on this path (one second at most, if the
  device does not answer) comes before the lock too, for the same reason.

## Measured

Twelve cells print without end on a full machine, 4 CPUs, 25 boots before the
change and 25 after it on each machine (run 52435228879). Growths refused only
because of promises:

| Machine | Before | After | Waits | At the limit | Mean wait |
|---|---|---|---|---|---|
| 9V74 | 1,827 | 18 | 34 | 0 | 18 us |
| 9V74 | 3,122 | 30 | 37 | 1 | 33 us |
| 7763 | 2,986 | 17 | 30 | 0 | 53 us |
| 9V45, 12 busy loops beside the VM | 27,250 | 820 | 6 | 4 | 2.6 ms |
| 6975P-C, 12 busy loops beside the VM | 81,207 | 78,401 | 314 | 294 | 0.8 ms |
| 6975P-C, 12 busy loops beside the VM | 135,254 | 47,941 | 190 | 182 | 0.8 ms |

On a host with CPUs to spare the change ends 99 % of them. On an overcommitted
one the host often stops the CPU that made the promise, for longer than the
limit, and much of the loss stays, as intended: the limit covers what the
kernel does, not the host. A wait measured there is longer than the limit when
the host stopped the waiting CPU too.
