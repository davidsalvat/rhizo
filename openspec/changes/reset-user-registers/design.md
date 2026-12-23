# Design

## D1. The list is the rule

Every register that code in ring 3 or EL0 can write is in one of three
states: **loaded** for the thread at every entry, **reset** when the CPU
changes cell, or **closed** (writing it faults). A register in none of them
is a bug. Whoever turns on a CPU feature adds its registers here and to
`cells/src/bin/registers.rs`.

### x86_64

| Register | State | Where |
|---|---|---|
| General registers, RIP, RSP | loaded | `RHIZO_ENTER_CELL` (`cpu.rs`) |
| RFLAGS | loaded, only CF PF AF ZF SF TF DF OF; AC, ID, NT, RF and IOPL are 0 | `and eax, 0xdd5` in the same macro |
| CS, SS | loaded, fixed values | `SYSRETQ`, `IRETQ` |
| DS, ES, FS, GS (selectors) | **reset (this change)** | `clear_segments` |
| FS base | loaded; **forced when the CPU changes cell (this change)** | `prepare_entry` |
| GS base | always 0: ring 3 only sets it by loading GS, and every data segment of the GDT starts at 0; `ARCH_SET_GS` is refused | `GDT` (`cpu.rs`) |
| `KERNEL_GS_BASE` | not reachable: in ring 3 it holds the kernel's base, which only `SWAPGS` (ring 0) exchanges | `RHIZO_ENTER_CELL` |
| x87, MMX, XMM, MXCSR | loaded before any code of the thread runs | `fp_enter` (`cell/fp.rs`), `fp_load` |
| x87 last instruction and data pointers | loaded or scrubbed | `fp_load` (`scrub-x87-pointers`) |
| YMM, ZMM, opmask, AMX, MPX bounds, `XCR0`, AMD LWP | closed: `CR4.OSXSAVE` is 0 | tested with `XSETBV` and `XGETBV` |
| PKRU | closed: `CR4.PKE` is 0 | tested |
| FS and GS base by `WRFSBASE`, `WRGSBASE` | closed: `CR4.FSGSBASE` is 0 | tested |
| Shadow stack pointer, user interrupt flag | closed: `CR4.CET` and `CR4.UINTR` are 0 | by reading |
| Performance counters | closed: `CR4.PCE` is 0, and `RDPMC` only reads | tested |
| Debug registers, MSRs, CR0-CR8 | closed: privileged | `MOV DR0` tested |

The PVH boot protocol starts the kernel with CR4 = 0 and `INIT` starts the
other CPUs so; the kernel only turns on the bits it names.

### AArch64

| Register | State | Where |
|---|---|---|
| X0-X30, SP, PC | loaded | `rhizo_enter_cell` (`cpu.rs`) |
| NZCV | loaded | the same, `SPSR_EL1` |
| SSBS, DIT, TCO, BTYPE | 0 at every entry | `and x2, x2, #0xf0000000` there |
| `TPIDR_EL0` | loaded at every entry | the same |
| `TPIDRRO_EL0` | EL0 only reads it; **cleared (this change)** | `close_registers` (`user.rs`) |
| V0-V31, FPCR, FPSR | loaded before any code of the thread runs | `fp_enter`, `fp_load` |
| `SCXTNUM_EL0` | **closed (this change)**: `SCTLR_EL1.TSCXT` | `close_registers` |
| Debug channel (`DBGDTR_EL0`, `MDCCSR_EL0`) | **closed (this change)**: `MDSCR_EL1.TDCC` | `close_registers` |
| `TPIDR2_EL0` | **closed (this change)**: `SCTLR_EL1.EnTP2` = 0 | `close_registers` |
| `PSTATE.DAIF` | **closed (this change)**: `SCTLR_EL1.UMA` = 0 | `close_registers` |
| Counters of the PMU | **closed (this change)**: `PMUSERENR_EL0` = 0 | `close_registers` |
| SVE, SME, `POR_EL0` | **closed (this change)**: `CPACR_EL1` holds FPEN and nothing else | `init_cpu` |
| Timers | closed: `CNTKCTL_EL1` holds EL0VCTEN and nothing else | `init_cpu` |
| `FPMR`, `GCSPR_EL0` | closed by the reset value of controls the hypervisor owns (`SCTLR2_EL1`, `HCRX_EL2`, `GCSCRE0_EL1`); tested, not set | — |
| Exclusive monitor, event register | cleared, set by every `ERET` (architecture) | — |

"Closed" by an unwritten control was luck: those fields are UNKNOWN at
reset, and the kernel read, changed and wrote back what it found.

## D2. When a CPU changes cell

`enter_user` already tests whether the CR3 value differs from the last one,
or its tag must be flushed. That test misses no change of cell. Another
cell has another root or tag. If a new cell got both from one that ended,
its `Live::clean` starts at 0, so its first entry on each CPU flushes. With
KPTI there was no such test: the entry stored the CR3 to load every time,
and now compares it with the one stored for that CPU and stores it only if
it differs.

It is true more often than needed: after a flush, or a slice on several
CPUs, a cell may be entered as "another" and find its own selectors null.
In 64-bit code they mean nothing but the bases, so no program that works
depends on them. A cell that moved the FS base by loading FS gets its
thread pointer back, as after a move to another CPU.

Threads of one cell on several CPUs each go through their own CPU's test.
Between threads of one cell on one CPU nothing is reset: they share memory.

## D3. The order

FS is loaded before the FS base is written, since the load sets the base.
AMD CPUs keep the base on a null load and Intel CPUs clear it, so the
write is not skipped on either. GS is loaded between two `SWAPGS`: its base
is the kernel's per-CPU data while the kernel runs. The kernel runs with
interrupts masked, and a non-maskable interrupt has no handler to return
from.

## D4. Alternatives

- **Reset at every entry.** Simplest to argue, but it adds four segment
  loads and a `WRMSR` (about 100 cycles) to every system call.
- **Save and restore the selectors per thread**, as Linux does. It needs
  room in `Registers` and the snapshot format, for values no program uses.
- **Remove the data segment from the GDT**, so that only null loads. `SS`
  needs it at `IRETQ`, and `SYSRET` fixes its place.

## D5. Cost

Instructions are counted under `-icount` and gated. That count does not
show what the segment loads and `WRMSR` cost in time: null loads are a few
cycles each, `SWAPGS` too, and `WRMSR` of the FS base about 100, paid only
where the next cell has the same thread pointer (it was written already
otherwise). The timing benchmarks of main show it (`cell.switch_ns`,
`cell.fork_us`).
