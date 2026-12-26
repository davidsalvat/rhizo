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

Measured again once long calls give up the CPU (`bound-long-calls` 1.2), on
three processors: 3.1 to 69.7 ms at worst. In each wait over 5 ms that was looked
into, the asker's CPU had taken the interrupt within 51 µs, and the cell was
back 5 to 10 ms later. The host took and let go the lock of `Shared` in a loop
to see whether the cell was there; the CPU giving it back needs that lock,
which is not fair, and could wait for it for long. D4 removes that.

## D4. The host waits for a cell without the lock

The host stores the cell's number in `CLAIM` and watches that word alone. The
CPU that gives the cell back clears it, in the same section of the lock in
which it puts the cell in `Shared::claimed` or files its end.

- *Who writes `CLAIM`.* `Host::take` sets it, under the lock, having seen a
  CPU's entry (`on_cpu`) name the cell. `give_back` clears it, under the lock.
  There is one host, so there is one claim at a time.
- *What the host may read once it is clear.* Nothing but `CLAIM`. It then
  takes the lock, and only what it finds there counts. The accesses to
  `CLAIM` are relaxed: the word is cleared while the lock is held, so the
  host's section comes after the whole of the other.
- *The claim is always cleared.* A CPU's entry is emptied only in
  `give_back`, or by a CPU that leaves a gang others still run. The last one
  to leave keeps its entry until its `give_back`. So whoever the host saw
  under the lock gives the cell back after it, and sees the claim.
- *A cell that ends meanwhile* ends in `give_back` too. The claim is cleared,
  `claimed` stays empty, and the host collects the record.
- *A CPU that does not answer* holds the host as before: both loops wait for
  the same CPU. What it may be busy with is bounded by `bound-long-calls`.

Measured on KVM (Firecracker, 4 CPUs), before and after in turns on the same
machine:

| | Before | After |
|---|---|---|
| Three cells ask without end, Xeon 8573C, 30 runs of 1 s each: requests answered | 190 to 457 | 7,282 to 8,786 |
| the mean request | 2.2 to 5.3 ms | 0.07 to 0.08 ms |
| the longest | 27.8 to 69.7 ms | 0.6 to 5.5 ms |
| The same, EPYC 7763, 10 runs each: requests answered | 945 to 2,186 | 9,444 to 9,848 |
| the mean request | 0.43 to 1.03 ms | 0.08 ms |
| the longest | 3.1 to 10.0 ms | 1.2 to 5.2 ms |
| A spinning cell taken 1000 times beside two such cells, Xeon 8573C, 6 boots each: p99 | 11.8 to 20.0 ms | 0.045 to 0.061 ms |
| A spinning cell alone, the same: p99 | 0.08 to 40.8 ms | 0.044 to 0.056 ms |

The last row says that any host operation on a running cell was held, not only
requests: in 4 of 6 boots the p99 was over 8 ms.

So charging a channel's room without taking the asker is not worth its cost.
The ways looked at:

- *Charge without taking the cell.* The meter lives in the cell's record,
  which the CPU running it holds alone, and its counts are not atomic. It
  would have to be shared, on the path of every page fault.
- *Charge in the asker's own `sendmsg`.* It needs a refund for each request
  refused, to save at most 0.08 ms of the host's time.
