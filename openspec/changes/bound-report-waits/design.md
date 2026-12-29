# Design

## D1. One limit for the whole wait

`memory::after_report` looks at the clock on every turn, as the wait for
promised memory does (`wait-for-promised-room`, D1). Past the limit it tries
once more and returns what that try gives.

Waiters are not put in order. Each round is offered to all of them, and one is
refused only at the end of its own second.

## D2. A parked cell's tables are rebuilt before it is taken out

A host operation takes its cell out of the scheduler. If the cell is parked,
its tables are rebuilt first, where the cell is filed. A try that finds no
memory for them gives back what it took and leaves the list of the cell's pages
as it was. The next try comes after the images kept loaded are dropped and
closing sockets have given way, and then after each round of a report (D1).

Between two tries the cell is where it was, parked. What happens to it then
happens as to any filed cell:

| Meanwhile | What happens |
|---|---|
| Its deadline passes | A CPU moves it to its run queue; the next try finds it there |
| A socket or a lock it waits for changes | The same |
| A CPU runs it | That CPU rebuilds its tables; the operation then stops the cell as it does any running one |
| It ends | The next try finds no live cell |
| A signal, or another host operation | Both are the work of the CPU that waits: they come after this one |
| Notices kept for it while it was parked | Posted, as before, once it is taken with its tables |

Nothing is filed again when the operation is refused, so a refusal asks for no
memory, and a cell waiting on a socket goes on waiting.

**What the operator sees.** A `suspend` refused this way answers `NoMemory`,
"the snapshot does not fit", as when the snapshot itself does not. A cell that
is not live answers `NotFound`. The two were apart already.

## Measured

Instruction counts under `-icount`, before and after, both kernels with a probe
for the first row (which moves the others a little from what CI reads):

| | Before | After |
|---|---|---|
| Suspend of a parked cell | 72,546 | 72,561 |
| `cell.suspend_insns` | 86,867 | 86,872 |
| `cell.crowded_fork_insns` | 33,002 | 33,007 |
| `cell.child_spawn_insns` | 62,937 | 62,947 |

Any operation that takes a cell pays 5 instructions, for a third state of what
it needs of the cell's tables. `cell.resume_insns` stays the same. The wait
itself runs only after a refusal.
