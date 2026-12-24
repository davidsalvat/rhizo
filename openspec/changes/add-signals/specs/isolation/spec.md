# Spec Delta

## ADDED Requirements

### Requirement: Signals stay within authority
No cell SHALL make a signal pending on a cell other than itself and its
descendants unless it holds a handle with the signal right on it; no
signal SHALL cross a domain without such a grant, and no `siginfo_t`
SHALL carry a number of another domain. A refused signal SHALL leave
nothing pending and tell nothing of whether its target exists.

#### Scenario: Two domains, same numbers
- **WHEN** a cell in each of two domains sends every signal to every number from 1 to 1000
- **THEN** only the sender and its descendants receive any, every other call returns `ESRCH`, and no cell of the other domain runs a handler

### Requirement: Signal returns load only what a cell may set
`rt_sigreturn` SHALL load from a frame only the registers and flags a
cell may set itself: no privileged `pstate` or `rflags` bit, the cell's
own `cs` and `ss`, lower-half `pc` and `sp`, and FP/SIMD state that the
CPU accepts; any other frame SHALL end the cell with `SIGSEGV` and leave
the kernel and other cells unchanged.

#### Scenario: Forged frames
- **WHEN** a cell calls `rt_sigreturn` on 20000 frames from a fixed-seed generator, with kernel addresses, privileged flags, foreign selectors and bad FP records, next to another cell
- **THEN** the cell never runs above EL0 or ring 3, each bad frame ends it with `SIGSEGV`, the other cell finishes, and every frame comes back

### Requirement: Bounded signal state
The kernel memory signals take SHALL be bounded and charged: a cell's
signal state SHALL count against its memory limit, at most 64
real-time signals SHALL be queued per cell, and signals in flight
between cells SHALL be bounded per target and per sending domain,
refused with `EAGAIN` past the bound, so that one domain never uses up
the room of another.

#### Scenario: Another domain's room
- **WHEN** the cells of one domain have as many signals in flight as their domain may
- **THEN** their next one is refused with `EAGAIN`, and a cell of another domain still sends its own

#### Scenario: Storm
- **WHEN** a parent sends 100000 standard and real-time signals to a child that blocks them all
- **THEN** standard signals coalesce, real-time ones stop at 64 with `EAGAIN`, and the child's kernel memory stays within its limit

### Requirement: Kernel work for a cell is its CPU time
The work the kernel does to run a cell SHALL count against its CPU time
quota, whether or not a thread of it runs: firing its timers, looking for a
thread to run, waiting for its lock, and finding what its threads wait for
next. What does not count SHALL be a fixed time per slice, whatever the
number of its threads: taking the cell and putting it back.

#### Scenario: A timer no thread runs for
- **WHEN** a cell with a CPU quota ignores `SIGALRM`, asks for it every microsecond and has every thread in `pause`, one thread, two or 201, on one CPU and on four
- **THEN** with one thread its quota counts all the time that passes but at most a fiftieth of a time slice per slice; with two it misses less per slice, of what the scheduler charges its domain, than a whole slice of the cell with one thread takes on each CPU; and with 201 it counts at least nine tenths of that charge
