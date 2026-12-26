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

- A cell that steps itself over a bus lock gets one `#DB` for both. It is
  its own step: the cell gets the signal, as before.
- `int1` and a step alone do what they did.
- None is left pending into a `SYSCALL`. A load of SS holds a `#DB` back over
  the next instruction, but only one that the load itself raises, and it locks
  no more than the descriptor whose accessed bit it sets. Those a cell can name
  are the 8-byte entries of our `GDT`, aligned to 8, so none crosses a line;
  there is no local table.
- A `#DB` in kernel code never comes here: it goes on being the kernel's
  own error. The CPU reports no bus lock at CPL 0.

## D3. No more than the trap

The kernel adds no wait: the time of the trap is charged to the cell, like
that of any of its faults.

**Rejected:** ending the cell, or a signal. A program with one by mistake works
on Linux, and must here.
