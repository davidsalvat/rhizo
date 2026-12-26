# multi-core Specification

## Purpose
How the kernel brings every CPU the firmware lists online and runs cells on all of them in parallel, each cell on one CPU at a time, with the same behavior as one CPU.

## Requirements

### Requirement: CPUs from the firmware
A kernel build that runs cells SHALL use the boot CPU and the other CPUs the
firmware describes, in firmware order: on AArch64 the `/cpus` nodes of the
device tree whose `enable-method` is `psci`, on x86_64 the enabled or
online-capable processors of the ACPI MADT (local APIC and x2APIC entries),
or, without ACPI, the enabled processors of the MP configuration table.
It SHALL use at most 16 CPUs and report `cpus: <n> online` on the boot
console once they are up.

#### Scenario: Four vCPUs
- **WHEN** the in-kernel test build boots on a VM with 4 vCPUs on QEMU, Firecracker or Cloud Hypervisor
- **THEN** the console shows `cpus: 4 online` and every in-kernel test passes

#### Scenario: One vCPU
- **WHEN** a kernel boots on a VM with one vCPU
- **THEN** it starts no other CPU and the console shows `cpus: 1 online`

### Requirement: CPU limit on the command line
The `smp=N` boot option (`N` from 1 to 65535) SHALL cap the number of CPUs
the kernel uses; with `smp=1` the kernel SHALL start no other CPU and
behave as a single-CPU kernel. A malformed value SHALL be ignored.

#### Scenario: smp=2 on four vCPUs
- **WHEN** the kernel boots with `smp=2` on a VM with 4 vCPUs
- **THEN** two CPUs are online

#### Scenario: Malformed limit
- **WHEN** the command line holds `smp=0` or `smp=x`
- **THEN** the kernel uses every CPU the firmware describes

### Requirement: Per-CPU stacks and data
Each CPU SHALL have its own kernel stack with an unmapped guard page below
it, its own exception stacks, its own number (0 for the boot CPU) readable
in constant time, and its own interrupt controller state (GICv3
redistributor or local APIC). A cell SHALL NOT be able to change where the
kernel finds its per-CPU data.

#### Scenario: Numbers and stacks
- **WHEN** a function runs on each CPU in turn
- **THEN** each reports its own number and runs on its own stack, above an unmapped guard page

### Requirement: Idle CPUs use no time
A CPU with nothing to do SHALL wait for an interrupt without a periodic
tick, and SHALL resume when another CPU hands it work and sends it a
wake-up interrupt, without missing a wake-up sent just before it waits.

#### Scenario: Work for an idle CPU
- **WHEN** the boot CPU hands a function to an idle CPU
- **THEN** the idle CPU runs it and the boot CPU gets its result

### Requirement: One idle CPU keeps the earliest deadline
Of the idle CPUs, one at most SHALL program its timer, for the earliest
deadline of the cells that are not running; the others SHALL wait for a
wake-up interrupt only. While a CPU idles, an idle CPU's timer SHALL cover
the earliest deadline: a CPU that takes work while none does SHALL wake an
idle CPU to take that deadline over.

#### Scenario: One cell sleeping
- **WHEN** one cell sleeps 300 ms while every other CPU of 4 vCPUs idles
- **THEN** the CPUs leave their waits at most a few times each, not at every slice, and the cell ends within 400 ms

#### Scenario: The CPU holding the timer takes work
- **WHEN** the idle CPU whose timer covers the earliest deadline takes work while another CPU idles
- **THEN** the other CPU is woken and programs its timer for that deadline

### Requirement: Kernel globals across CPUs
Kernel globals (frame allocator, heap, and every other `sync::Global`)
SHALL be safe to use from all CPUs at once: a CPU that finds a global held
by another CPU SHALL wait for it, and a CPU that asks again for a global it
holds SHALL panic (reentrance is a bug).

#### Scenario: All CPUs at once
- **WHEN** every CPU increments a shared global and allocates and frees kernel heap many times at the same time
- **THEN** no increment is lost and every allocation is freed

#### Scenario: Reentrance
- **WHEN** a CPU asks for a global it already holds
- **THEN** the kernel panics instead of deadlocking

### Requirement: Cells isolated on every CPU
Cells running at the same time on different CPUs SHALL stay isolated from
each other exactly as on one CPU: each sees only its own memory, files,
registers and FP/SIMD state, and every frame and tag returns when they
end. A cell's FP/SIMD state and address space SHALL leave a CPU with the
cell, so the next CPU to run it continues it unchanged.

#### Scenario: Many programs at once
- **WHEN** four copies each of `counter`, `filer`, `libc_threads`, `chatter` and `threads` run at once on 4 vCPUs
- **THEN** each prints exactly what it prints alone and exits with 0, and all memory comes back

### Requirement: TLB coherence across CPUs
No CPU SHALL use a stale translation of a cell: one that an address-space
change of the cell (unmap, protection change, copy-on-write, fork) removed
or narrowed, or one that a previous holder of the cell's tag left. Where
invalidation is per CPU (x86_64), a CPU SHALL drop the cell's tag before it
next runs the cell if the cell's translations shrank, or the cell got its
tag, since that CPU last dropped it.

#### Scenario: Copy-on-write on several CPUs
- **WHEN** forks of a cell and templates run, write and exit on 4 vCPUs
- **THEN** each sees only its own writes, as on one CPU

### Requirement: Translations shrunk under running threads
Where invalidation is per CPU (x86_64), when the translations of a cell
shrink while other CPUs run its code, those CPUs SHALL be interrupted and
SHALL NOT run the cell's code again until the change is complete, so that
once the system call or fault that shrank them returns, and before any
frame it freed is reused, no CPU can reach the old translation. Where
invalidation is broadcast (AArch64), no interrupt SHALL be sent for it.

#### Scenario: Unmapped under a reader
- **WHEN** one thread of a cell reads a page in a loop on one CPU while another thread of the cell unmaps it on another CPU and then raises a flag
- **THEN** the reader never reads the page after it has seen the flag: its next read faults and the cell ends with a fault

### Requirement: CPUs let go of the cells they give back
A CPU SHALL no longer use a cell's tables or hold its FP/SIMD state once it
has given the cell back, so another CPU can run the cell, or free it, at
once.

#### Scenario: A cell that moves
- **WHEN** two cells computing with different FP/SIMD values yield to each other on 4 vCPUs, each moving between CPUs
- **THEN** each gets its exact result

### Requirement: Cells stopped before host operations
Suspend, resume, fork, freeze, kill and spawn SHALL act on cells none of
whose threads runs on any CPU, including cells whose threads ran on
several CPUs at once. Made between runs, they SHALL find every cell given
back. Made from a run's stop condition, while the other CPUs run cells,
an operation on a cell SHALL stop only the CPUs running that cell, and
only until they have given it back; a cell that ends meanwhile SHALL be
reported as ended, and no other cell SHALL be stopped.

#### Scenario: Suspend between parallel runs
- **WHEN** `counter` runs next to spinning cells on 4 vCPUs, and is suspended and resumed from its snapshot's bytes after every few slices until it exits
- **THEN** its whole output is the uninterrupted one

#### Scenario: A cell on several CPUs
- **WHEN** `parsum` computing with 4 threads on 4 vCPUs is suspended and resumed from its snapshot's bytes, or forked, between runs of a few slices, until it exits
- **THEN** the resumed cell and every child print the uninterrupted output

#### Scenario: Operations during a run
- **WHEN** on 4 vCPUs, from the stop condition of one run, the host suspends and resumes `counter` from its snapshot's bytes after every slice of the boot CPU, suspends, resumes and forks `parsum` computing with 4 threads, and kills and replaces a spinning cell, until `counter`, `parsum` and the fork end
- **THEN** each prints the uninterrupted output and no cell is lost

### Requirement: Shared copy-on-write memory changes one CPU at a time
Changes to page tables and frames that cells share copy-on-write (resolving
a write, unmapping, changing protections, freeing) SHALL be made by one CPU
at a time, so reference counts stay exact; cells that share no memory SHALL
not wait for each other.

#### Scenario: Children of one parent at once
- **WHEN** children forked from one cell write to and free shared pages on several CPUs at the same time, then exit
- **THEN** every shared frame and table is returned

### Requirement: Kernel allocations survive fragmentation
A large kernel heap allocation SHALL succeed whenever enough frames are
free, contiguous or not.

#### Scenario: No two free frames together
- **WHEN** every other free frame is taken and the kernel allocates 1 MiB
- **THEN** the allocation succeeds, holds what is written, and its frames come back when it is freed

### Requirement: System calls without sockets do not take turns
A system call that uses no socket SHALL NOT wait for the kernel's sockets
lock. A system call that uses sockets SHALL hold that lock from its first
use of a socket until it has joined the wait queues of the sockets it
looked at. The scheduler SHALL take the lock only when a change woke
waiters that were not woken yet.

#### Scenario: Pipes, counters and epoll
- **WHEN** a cell writes and reads a pipe and an event counter, and waits on an `epoll` instance holding only the counter
- **THEN** none of these calls reaches the sockets, and a call creating a socket does

#### Scenario: Cells making system calls on every CPU
- **WHEN** four cells per CPU write and read their own pipe 20,000 times each, on 4 CPUs at once
- **THEN** they finish and `cell.syscall_scaling_pct` is reported

### Requirement: The same time on every CPU
Every CPU's timer SHALL count time at the boot CPU's rate: a time slice and
a timed wait of the kernel SHALL last as long on any CPU as on the boot
CPU, as measured by the counter.

#### Scenario: A timed wait on each CPU
- **WHEN** each CPU in turn waits 20 ms on its own timer, on 4 vCPUs
- **THEN** each wait lasts at least 18 ms by the counter

### Requirement: Timed waits end without a timer storm
A CPU that waits for a deadline with its timer SHALL go back to its
periodic tick without its timer ever being periodic with a period shorter
than the tick, whatever the length of the wait, so that a VMM emulating
the timer is never asked to fire it faster than the tick.

#### Scenario: Back to the tick after any wait
- **WHEN** the register writes of a wait of 0 ns, 16 ns, 10 ms or any other length, then of the return to the tick, are applied in order
- **THEN** after each write the timer is one-shot, masked, or periodic with the tick's count, and after the last it is periodic with the tick's count

### Requirement: Host operations do not pause other cells
A host operation made from a run's stop condition SHALL NOT stop a cell it
does not act on: on a machine with CPUs to spare, such a cell SHALL keep
running through the operation, and one whose sleep ends while the host
works SHALL run, whichever CPU's timer was to wake it. An operation that only
reads a cell waiting for a CPU SHALL NOT move it to another one.

#### Scenario: A cell counting through forks and snapshots
- **WHEN** on 4 vCPUs `progress` counts while, in five batches of at least 50 ms each, the host forks a spinning cell, kills the child, and suspends and resumes the spinner, from the run's stop condition
- **THEN** the count read from `progress`'s memory, without stopping it, grows during every batch

#### Scenario: A cell sleeping while the host works
- **WHEN** on 4 vCPUs, from the run's stop condition, the host writes a file of a cell that sleeps 1 ms at a time and then works on, the boot CPU's timer covering the cell's deadline or no CPU's
- **THEN** the cell finds the file and ends while the host still works

#### Scenario: A computing cell read at each pass
- **WHEN** on 4 vCPUs the run's stop condition reads the output of a cell that computes at each pass, for up to ten times 50 passes
- **THEN** in one of those times CPUs leave their waits fewer than 25 times: the cell stays on the boot CPU

### Requirement: A run sees cells stop on any CPU
On several CPUs, the boot CPU SHALL check a run's stop condition again
soon after a cell ends or the last running cell stops, whichever CPU ran
it, including when that happens after the boot CPU last checked the
condition and before it waits for work.

#### Scenario: Cell stopping on another CPU
- **WHEN** on 4 vCPUs the host runs, 50 times, a new cell that prints a line and sleeps an hour, each run until the cell has printed that line
- **THEN** every run ends less than one second after it started
