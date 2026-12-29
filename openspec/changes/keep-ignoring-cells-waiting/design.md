# Design

## D1. A parked cell goes back where it was

`Scheduler::remove` gives a waiting entry back as runnable: what it waits for
is checked again when it runs. A cell with its tables pays a short slice for
that, and waits again. A parked one pays its tables.

So a parked cell taken out and put back is filed by what its threads say
(`file`, which has a cell new to the scheduler make its calls again, but not a
parked one: it is on its wait queues still): asleep until its time, waiting, or
runnable if a thread can run. A change on a socket while it was out is in
`Shared::nudged`, which is looked at first, under the lock that files it: no
wake-up is lost.

Who puts back a cell that may be parked:

| Caller | What it does |
|---|---|
| `Host::post_notice` | files it as it was, now |
| `Host::count_first` (first limit of a copy) | files it as it was, now (no test shows a difference) |
| `Host::wake` | runnable if a deadline of its ended, else as it was, now |
| `Host::take`, a cell its CPU gave back parked | files it as it was, then tries as for any parked cell |
| `Host::rouse` (a disk answered) | a thread of it can run: runnable |
| `Closing::put_back`, `let_go_on`, `empty_into` | stopped as a CPU picked it to run: runnable |

Every other caller of `requeue` has the cell from `take_cell`, with its tables:
it may look again in a slice, as before.

## D2. A signal it handles waits with it

Delivery writes the cell's memory, so the signal is kept (`signals::KEPT`) and
posted when the cell has its tables. Until then the cell sleeps, 10 ms at a
time (`RETRY_NS`) or until its deadline, and tries for its tables. Refused, its
slice files it again. A signal sent to it meanwhile tries too. A change on a
socket it waits on nudges it, and it sees that at the next try: up to 10 ms
late, never lost.

## D3. A signal that ends it

`Abi::notice_ends` tells from the cell's records whether a thread would take
the signal with a default action that ends the cell. The cell runs next. If its
tables do not fit, it ends by that signal then, for which it needs none.

## Measured

Instructions under `-icount`, x86_64, added to a signal to a cell that is not
parked and ignores it: 2, to 881. To a resume or a fork: 7. To
`cell.child_spawn_insns`: 15, to 62,962. To a switch between cells: none.

A retry filed with the waiting cells, rather than asleep, was tried first: a
second caller of the waiting set's insertion had every wait pay for a call, 46
more in a round trip over a channel.
