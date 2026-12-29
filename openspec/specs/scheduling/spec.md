# scheduling Specification

## Purpose
Defines how several cells share the CPU: preemption, yielding and sleeping.

## Requirements

### Requirement: Many cells at once
The kernel SHALL keep several cells alive at the same time and run each
runnable cell in turn until it exits, is killed or sleeps.

#### Scenario: Interleaved output
- **WHEN** two cells that each print a line and yield, several times, run together
- **THEN** both complete with their full output and exit status

### Requirement: Preemption
A cell that does not make system calls SHALL be preempted when its time slice
ends, so it cannot keep other cells from running.

#### Scenario: Spinning cell
- **WHEN** a cell spins forever and another cell prints and exits
- **THEN** the second cell completes while the first is still running, and the first can then be killed

### Requirement: Yield
`sched_yield` SHALL let the next runnable cell run and return 0.

#### Scenario: Ping-pong
- **WHEN** two cells call `sched_yield` in a loop
- **THEN** they alternate and both finish

### Requirement: Sleep without CPU
A cell in `nanosleep` or `clock_nanosleep` SHALL not run until its deadline
and SHALL not consume CPU while it waits; it resumes no earlier than the
deadline.

#### Scenario: Sleep
- **WHEN** a cell sleeps 20 ms
- **THEN** the call returns 0 after at least 20 ms of monotonic time

### Requirement: Threads share their cell's time
The scheduler SHALL share the CPUs between cells, and the threads of a cell
SHALL take turns within the time its cell gets: a preempted or yielding
thread lets the cell's next runnable thread run when the cell runs again,
and a thread that blocks lets the cell's next runnable thread run at once,
in the same slice, without changing address space or tag. A thread SHALL
NOT starve the other threads of its cell.

#### Scenario: Spinning thread
- **WHEN** one thread of a cell spins forever and another thread of the same cell prints and calls `exit_group(0)`
- **THEN** the cell ends with status 0 and the output

### Requirement: Threads do not buy CPU time
Creating threads SHALL NOT give a cell more CPU time than another while
cells wait in a run queue: only CPUs that find no cell to take run more
threads of a running cell (requirement "Idle CPUs run threads of running
cells").

#### Scenario: Thread count does not buy time
- **WHEN** a cell that prints and yields runs next to a cell with four spinning threads, and then next to a cell with one spinning thread
- **THEN** it completes after the same number of scheduling steps both times

### Requirement: Blocked threads use no CPU
A thread waiting on a futex or sleeping SHALL NOT run until it is woken or
its time comes. A cell whose threads all wait SHALL NOT run until the
earliest timeout among them; when none of them has a timeout, the cell SHALL
never run again on its own (as on Linux, it is deadlocked) and can still be
killed, suspended or forked.

#### Scenario: Waiting threads
- **WHEN** a cell's threads all wait on futexes without timeout while another cell runs
- **THEN** the other cell completes, the waiting cell stays live without running, and it can be killed

### Requirement: Waiting on descriptors
A cell whose system call must wait for a descriptor SHALL leave the run queue
until a socket the call looked at changes or its deadline passes; it then
runs again and its call completes or waits again. A change to a socket SHALL
NOT make runnable a cell none of whose calls waits on that socket. The
scheduler SHALL receive the time from its caller, never read a clock.

#### Scenario: Deadline
- **WHEN** a cell waits with a deadline and nothing happens
- **THEN** it becomes runnable once the time passed to the scheduler reaches the deadline, not before

#### Scenario: Only the waiters of a socket wake
- **WHEN** a server cell waits in `accept` on one port while a client and a server cell exchange 50 messages on another port
- **THEN** the idle server never becomes runnable, and no cell woken by a socket change finds nothing and waits again

#### Scenario: Waking one waiter
- **WHEN** several cells wait and one of them is woken by its key
- **THEN** only that one becomes runnable, and the others keep waiting until their own wake-up or deadline

### Requirement: Cells on every CPU
A host run SHALL run its cells on every CPU online, a cell's threads on
one or more CPUs at a time, each CPU for a slice. Each CPU SHALL be
preempted by its own timer. A run SHALL end only after every CPU has given
back every cell, so that between runs no thread of any cell runs anywhere.
Cells that a host operation made runnable during a run SHALL be taken by
an idle CPU, if one is idle, without waiting for the boot CPU.

#### Scenario: CPU-bound cells
- **WHEN** two CPU-bound cells per CPU run on 4 vCPUs
- **THEN** they all finish, and between them they ran on all 4 CPUs

#### Scenario: Busy CPUs
- **WHEN** more cells spin for ever than there are CPUs, next to a cell that prints and exits
- **THEN** that cell completes while the spinners keep running

### Requirement: Per-CPU run queues
Each CPU SHALL have its own queue of runnable cells. A CPU SHALL take the
first cell of its own queue, and, when its queue is empty, the cell that
has waited longest in the other queues. With one CPU this SHALL be the
round robin of a single queue.

#### Scenario: Any interleaving
- **WHEN** several CPUs take, preempt and put to sleep cells in any order
- **THEN** no cell is lost or held twice, none runs before its wake time, and a CPU finds nothing only when no queue holds a cell and no sleeper is due

### Requirement: Balanced queues
A preempted or yielding cell SHALL go back to the end of its CPU's queue
unless that queue holds more cells than the shortest one; then to the end
of the shortest. A new, resumed or forked cell SHALL join the shortest
queue (the lowest-numbered CPU on ties). A sleeper whose time has come
SHALL join the queue of the CPU that finds it.

#### Scenario: Nobody starves
- **WHEN** in every round each CPU takes a cell and gives it back, in any order
- **THEN** every cell runs at least once in any run of as many rounds as there are cells, and the queues stay balanced

### Requirement: Stepping on one CPU
`Host::step` SHALL run one slice on the calling CPU alone: the runnable cell
that has waited longest in any queue, or, when every cell sleeps, a wait
for the first to wake. Step counts SHALL therefore not depend on the number
of CPUs.

#### Scenario: Thread count does not buy time on several CPUs
- **WHEN** the in-kernel tests that count scheduling steps run on 4 vCPUs
- **THEN** they observe the same step counts as on one CPU

### Requirement: Idle CPUs run threads of running cells
A CPU that finds no cell in any run queue SHALL join a running cell that
has a runnable thread no CPU runs (the cell started running first, first)
and run that thread; the cell's threads SHALL then take turns among the
CPUs that run the cell, by thread identifier. A cell with one thread,
`Host::step` and a kernel with one CPU SHALL run every cell on one CPU at
a time.

#### Scenario: Four threads, four CPUs
- **WHEN** a cell with four CPU-bound threads runs alone on 4 vCPUs
- **THEN** the kernel records that its threads ran on at least two CPUs at the same time, and `cell.thread_scaling_pct` measures how much sooner it finishes than with one thread

### Requirement: Leaving a running cell
A CPU SHALL leave a cell it runs with other CPUs when its thread blocks and
no other thread of the cell is left for it, when its thread yields, and at
the end of its slice. The last CPU to leave SHALL give the cell back to
the run queues as one cell: runnable, waiting or asleep, as its threads
say, or ended.

#### Scenario: Any interleaving
- **WHEN** several CPUs start, join and leave running cells in any order
- **THEN** a CPU runs at most one cell, joins only a cell that offers a thread, and exactly the last CPU to leave a cell gets it back

### Requirement: Waits on a cell's own descriptors
A thread waiting on descriptors SHALL also run again when another thread of
the same cell changes one of the cell's pipes, event counters or `epoll`
instances.

#### Scenario: A thread waits on a pipe of its cell
- **WHEN** one thread of a cell waits to read an empty pipe and another thread of the cell writes to it
- **THEN** the waiting thread becomes runnable and its read completes

### Requirement: No lost socket change
A socket change made while a cell is still being filed as waiting (by
another CPU, after the cell's call found nothing ready) SHALL NOT be lost:
the cell SHALL look again once it is filed or next taken.

#### Scenario: A change before the filing
- **WHEN** a cell's call finds nothing ready and, before the cell is filed as waiting, another CPU queues bytes on that socket
- **THEN** the cell runs again and its call completes

### Requirement: Host wake-ups are not lost
A wake from the host (`Host::wake`) SHALL end the sleeps and time out the
timed waits of the cell's threads; when none of them waits with a
deadline yet, the next wait with a deadline of one of its threads SHALL end
at once.

#### Scenario: Woken on the way to its sleep
- **WHEN** the host wakes a cell that printed `ready` and yielded, and that will then sleep for an hour
- **THEN** its sleep ends at once and it exits within two scheduling steps

### Requirement: A run with a time limit ends on time
A host run given a time limit SHALL end by that limit, within a slice, on
any number of CPUs, whatever its cells wait for and whichever CPU's timer
holds their deadlines.

#### Scenario: Cells sleeping an hour
- **WHEN** one cell per CPU sleeps an hour on 1 or 4 vCPUs, and the host runs them 20 times with a limit of 50 ms each
- **THEN** each run ends within 500 ms (its limit and a slice, with room for an emulated machine), and the cells still sleep

### Requirement: Cells found by identifier
The scheduler SHALL find, take out and change a cell by its identifier,
wherever it is (a run queue, the sleepers, the waiting set), without
reading the other cells it holds.

#### Scenario: Any place
- **WHEN** entries are runnable, sleeping and waiting on several CPUs' queues, and one is changed, found again and taken out by its key
- **THEN** the right entry comes out, with its wake time if it slept, and a key no entry has finds nothing

### Requirement: Sleepers found without a search
The scheduler SHALL find, take out and change a sleeping entry by its key
in time logarithmic in the number of sleepers whenever no other sleeper
put to sleep since has a key with the same low bits, without any work
when entries are taken to run or given back. Wherever its hint fails, it
SHALL find the entry by searching, so a lookup by key always gives what a
search of every place gives.

#### Scenario: Stale and shared hints
- **WHEN** entries sleep with keys sharing their low bits, some wake and are requeued, others sleep again at the same time as another
- **THEN** finding, changing and removing each by its key gives the same entry, and wake time, as a search of every queue, the waiting set and the sleepers

### Requirement: Cell bookkeeping does not grow with the cells
The kernel's record of a cell's place in the ownership tree SHALL cost a
cell that ends, and a cell that is resumed, an amortized constant amount
of work, whatever the number of other cells, so that the cells still
running do not wait behind the ends and resumes of others.

#### Scenario: Thousands of cells end together
- **WHEN** 10,000 cells of the ownership tree end one after another
- **THEN** the tree's work for all of them together is at most a constant number of passes over the tree, not one per cell, and every remaining cell keeps its node, place, domain and number

#### Scenario: Resumes among thousands of cells
- **WHEN** a cell suspended among 10,000 others is resumed under a new identifier
- **THEN** it keeps its place, parent, children and domain, takes a new number, and no other cell's node moves

#### Scenario: The server workload's latencies
- **WHEN** the server workload of `cargo xtask bench` runs 10,000 workers on QEMU `microvm`
- **THEN** `density.sched_p99_us` and `density.wake_p99_us` are within the `ci` thresholds of the baseline set before the ownership tree, and lazy resumes (`resume_ns` in its breakdown line) cost what they did then

### Requirement: Shares by weight hold as charged
While cells share the CPUs by weight, each busy domain's CPU time as the
scheduler charges it SHALL stay within one slice of its weight's part of
the total, whatever the slices' lengths, including slices a busy host
stretched by stopping the virtual CPU. The time a slice lasted SHALL be
charged to the cell that held the CPU. Tests of shares SHALL measure the
charged time over enough slices that one slice is within their bound.

#### Scenario: Stretched slices
- **WHEN** two busy domains of any weights run slices of any length, up to 20 nominal slices each, with one CPU stepping through the queues of one to four CPUs
- **THEN** after every slice each domain's charged time is within the longest slice so far of its weight's part of the total

#### Scenario: Weights 300 and 100 on a busy host
- **WHEN** two spinning roots of weights 300 and 100 run on one CPU for at least 1 s, and until their charged time is at least 20 of the longest slice charged, while the host runs other work
- **THEN** the root of weight 300 has 70 to 80 % of their charged time

### Requirement: Shares by weight hold for any number of domains
While cells share the CPUs by weight, the domain a CPU runs next SHALL be
chosen so that each busy domain's charged CPU time stays within one slice
(the longest charged so far) of its weight's part of the total, whatever
the number of domains and the slices' lengths. A domain's finishing
virtual time SHALL count the longest slice charged so far. In-kernel test
builds SHALL count each domain's charged time exactly, and other builds
SHALL NOT count it.

#### Scenario: Three or more domains, stretched slices
- **WHEN** three to six busy domains of any weights run slices of any length, up to 20 nominal slices each and mixed with short ones, with one CPU stepping through the queues of one to four CPUs
- **THEN** after every slice each domain's charged time is within the longest slice so far of its weight's part of the total

#### Scenario: Many cells do not buy CPU, on a busy host
- **WHEN** on one CPU a domain of 16 spinning cells and a domain of one spinning cell, with equal weights, run for at least 2 s, and until their charged time is at least 20 of the longest slice charged, while the host runs other work
- **THEN** each domain has half of their charged time within 5 %

### Requirement: Shares never outgrow the kernel's memory
The memory the scheduler needs for a cell that enters, is placed, moves or
is promoted SHALL be taken before anything changes, and the operation
refused for lack of memory when cells may not take that much. For a cell with
memory left of its limit the kernel SHALL give its own reserve, down to a
quarter of it, for the tables it keeps, so its limit still holds in full
afterwards. Queueing a live cell SHALL need no memory.

#### Scenario: A move and a promotion without memory
- **WHEN** in a tree of 2,000 cells with no memory free a cell with nothing left of its memory limit moves one of its children, then promotes it
- **THEN** both requests are refused with `ENOMEM`

#### Scenario: A reserved parent beside a full machine
- **WHEN** the same cell has memory of its limit left
- **THEN** both requests succeed, and a cell that promoted a child so can still take all its limit leaves it

#### Scenario: Loud cells beside a full machine
- **WHEN** other cells have printed until the kernel keeps no more of it, on a full machine, and a cell with memory of its limit left moves a child and promotes it
- **THEN** both requests succeed

### Requirement: What the scheduler's tables take of the reserve
What the tables hold SHALL follow the most cells there have been at once, not
how often cells ask, and memory cells give back SHALL fill the reserve before
cells may take any. While the reserve is that low, a change that needs a table
to grow is refused to every cell.

#### Scenario: Many cells beside a full machine
- **WHEN** a cell with memory of its limit left promotes a child on a full VM of 192 MiB, with 1 or 4 CPUs
- **THEN** it is made a root with 24,000 entries in the tree, and refused with `ENOMEM` with 32,000 (as measured on that VM, not a promise for others)

### Requirement: An end without memory for the shares
When a cell ends without memory for the shares of the cells that stay, those
SHALL keep the shares they had, a promoted cell within the domain it left
and every CPU cap it was under. The kernel SHALL try again at every other end,
and 100 ms after the first try, then after twice as long each time up to 1 s,
until it finds the memory, and SHALL NOT wake for it afterwards.

#### Scenario: A parent ends without memory
- **WHEN** in a tree of 2,000 cells with no memory free the parent of a cell to be promoted ends, while another domain has children
- **THEN** the promoted cell stays in its old domain's part of the CPU, and is charged in its own domain once memory is free, also when it runs on no CPU but others than the boot one

### Requirement: A cell starts at its domain's clock
While cells share the CPUs by weight, a new, copied or resumed cell SHALL start
at its domain's clock on the CPU it comes to: the virtual time of a cell that
always had work there. A cell that wakes or changes CPU SHALL be ahead of that
clock by what it used and has not waited for yet, or behind it by what it was
owed when it left, a slice at most. Time it did not use SHALL NOT be owed back,
and what a cell is owed SHALL NOT pass to another.

#### Scenario: A cell that slept
- **WHEN** a cell sleeps while the one other cell of its domain runs 500 slices, and then both have work
- **THEN** they take turns from then on

#### Scenario: A cell that blocks briefly
- **WHEN** a cell of a half to a fiftieth of its domain runs for less than a slice and then blocks for 1 ms or less, over and over, beside others that always have work
- **THEN** it gets 95 % of its part, or of what it can use if it waits for one slice of theirs each time when that is less

#### Scenario: What a cell is owed
- **WHEN** a cell that waited for its turn is followed by a new one, has a child, or goes to another domain and back
- **THEN** the cell that comes waits as any new one does

### Requirement: A cell keeps its part whatever its siblings do
While cells share the CPUs by weight, on one CPU a cell that always has work
SHALL get its part of its domain's time, by the shares of the cells that can run
at each moment, within a slice for each of them and two more, however long it
runs and whatever the others do.

#### Scenario: Cells that come and go
- **WHEN** cells that always have work run beside a sibling whose children end, are suspended and resumed, make children that end with them, move between parents, change weight or take turns, in any mix, on one CPU
- **THEN** the cells with work get their part within that bound, and none waits longer, at its share, than a slice for each cell that can run

#### Scenario: On several CPUs
- **WHEN** the same run on two to four CPUs
- **THEN** the cells with work, all of one weight, get at least half of their part, and none waits more than two slices longer for each CPU
