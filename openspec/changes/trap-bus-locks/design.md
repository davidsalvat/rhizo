# Design

## D1. The trap

`DEBUGCTL` bit 2 makes a bus lock at CPL 3 raise `#DB` after its instruction,
on CPUs with CPUID leaf 7, ECX bit 24. `cpu::init_cpu` writes the register
whole on every CPU, as it did with 0. Only the kernel can write it.

The exception takes the way every fault of a cell takes, with KPTI and
without. `UserFault::emulate`, asked for what the kernel answers by itself,
says yes to it, so a cell on one CPU and a cell on several go on alike. It is
asked after the page faults of a cell on one CPU, and behind its test for
`#GP`, so no path that is measured gets an instruction, but for one comparison
on a page fault of a cell whose threads run on several CPUs.

## D2. Telling it from any other `#DB`

`DR6` bit 11 is 0 after a bus lock, and 1 for everything else and on CPUs
without the trap. The CPU never sets it back, nor clears the bit of a step, so
the kernel writes `DR6` back after each `#DB` of a cell.

- A cell that steps itself over a bus lock gets one `#DB` for both. The cell
  gets its signal, as before, and the bus lock counts as any other (D3): once
  the signal's frame is made the thread rests, and its handler runs after.
- Reading `DR6` readies it for the next, so it is read once, in `emulate`, which
  every `#DB` of a cell goes through first. What it said is kept for the CPU
  until the thread's rest is decided.
- `int1` and a step alone do what they did.
- None is left pending into a `SYSCALL`. A load of SS holds a `#DB` back over
  the next instruction, but only one that the load itself raises, and it locks
  no more than the descriptor whose accessed bit it sets. Those a cell can name
  are the 8-byte entries of our `GDT`, aligned to 8, so none crosses a line;
  there is no local table.
- A `#DB` in kernel code never comes here: it goes on being the kernel's
  own error. The CPU reports no bus lock at CPL 0.

## D3. One a millisecond

The time of the trap is charged to the cell, like that of any of its faults.
The cells of a domain may lock the bus once a millisecond between them. Each
one costs its cell a millisecond, times the cells of its domain that still pay
for theirs (`rhizo_cell::rests`). A thread that makes one while its cell still
pays rests until what was owed is paid; the threads of a cell rest in turn. So
the first is free, and in the long run a domain makes one a millisecond,
whatever its cells, threads and CPUs.

- The slice ends as it does when a thread sleeps: the cell pays for what it
  used and loses nothing else, and no CPU and no lock is held meanwhile. The
  cell's other threads that can run do. In a gang only the thread that trapped
  leaves its CPU, which takes another of the cell's or looks at the run
  queues, as after a call that waits.
- The rest is a new kind of wait (`Wait::Rest`), as the thread is in no call:
  its registers stay as they are and no signal ends it. A handler runs after
  the rest. No snapshot holds it: the cell goes on without what was left.
- A program with a rare one, further apart than a millisecond, pays the trap
  and nothing else. One that makes them close together loses up to a
  millisecond at each and, where another cell wants the CPU, the rest of its
  turn. It runs slowly, but right.
- No cell waits for what another ran up. What the cells of a domain do to one
  another is that theirs cost more while several pay.
- Known limits: the first of each cell comes before any rest, so a domain that
  starts cells makes one more with each. Domains side by side have a
  millisecond each: how many there are is for the owner of the machine to say.
- What cells owe is in one table behind a lock, which only a trap takes and
  goes through: one entry for each cell that still pays.

**Rejected:** a rate per cell. A domain with n cells would make n times as
many.

**Rejected:** ending the slice and no more. Measured: with a free CPU the
cell comes straight back, and nothing but the trap limits it.

**Rejected:** a rest after each, however far apart. Measured: beside another
cell on one CPU, a program with 8 of them took three times as long, as it lost
the rest of its turn 8 times.

**Rejected:** one turn for the whole machine. A cell could then make another
one wait for it.

**Rejected:** ending the cell, or a signal. A program with one by mistake works
on Linux, and must here.
