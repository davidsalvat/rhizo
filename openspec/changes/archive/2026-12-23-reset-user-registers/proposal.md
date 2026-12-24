# Proposal

## Why

Ring 3 can load DS, ES, FS and GS on x86_64, and the kernel neither saves
nor resets them. Two things follow, both found by reading and shown by the
tests of this change on main:

- **A cell changes the thread pointer of another.** Loading FS sets its
  base. The kernel skips the write of the FS base when the next thread has
  the value it wrote last, so a cell that shares its thread pointer value
  (any copy of the same template or fork) runs on the base the first one
  set. Its next access to thread-local storage faults: an agent can end
  its siblings, and copies of a published template in other domains.
- **The selectors pass from cell to cell.** Each holds one of at least 9
  values, so about 12 bits go from one cell to the next at every switch,
  between domains that share no channel and with no audit record.

On AArch64 the thread pointer is written on every entry, but the kernel
leaves other registers of EL0 as the hypervisor or firmware set them up.
Where `SCXTNUM_EL0` (FEAT_CSV2_2) is open, it is a 64-bit register any
cell writes and the next one reads.

## What Changes

- x86_64: when a CPU enters another cell than it ran last, it loads null in
  the four selectors and then writes the FS base, whatever it wrote before.
- AArch64: every CPU closes, at start, the registers EL0 could write and
  the kernel does not switch, and clears `TPIDRRO_EL0`.
- The design lists every register ring 3 or EL0 can write, with what resets
  or closes it. A new one is added there, and to the tests, first.

## Capabilities

### Modified Capabilities

- `isolation`: no register cell code can write keeps a value of another
  cell.

## Impact

`kernel/src/arch/{x86_64,aarch64}/user.rs`, one test cell and three
in-kernel tests. A few instructions and one `WRMSR` for each switch between
cells on x86_64, none for a system call that goes back to its cell. No
snapshot format or protocol changes.
