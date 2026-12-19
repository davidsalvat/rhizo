# Proposal

## Why

Spawning a cell maps and zeroes 16 stack pages (64 KiB) below the top of
its stack, whatever its arguments, and the program usually touches one or
two of them. On x86_64 that is about 8,200 of the 20,400 instructions of
`cell.spawn_insns` (performance pass, pull request #163): fifteen frames
allocated, zeroed, mapped, charged and, at the end, freed for nothing.
The pages also stay in the cell: an idle cell's snapshot carries 64 KiB of
stack, nearly all of it zeros, which is most of `cell.suspended_bytes`.

The stack already grows on demand (spec `linux-abi`, *A stack that
grows*, design D5 of `add-cpython`): a fault on an unmapped page within
8 MiB below the top maps a zeroed page, counted against the cell. So the
eager pages buy nothing that the fault path does not already give.

## What Changes

- **Spawn maps only the pages its initial stack takes.** `build_stack`
  works out where the strings, `argv`, `envp` and the auxiliary vector go
  before it maps anything, then maps and zeroes exactly the pages from the
  one holding the initial stack pointer to the top: one page for a program
  with short arguments, more for arguments that span several. The limit on
  what the initial stack may take stays 64 KiB (`STACK_ARGS_PAGES`, the old
  `STACK_PAGES`); what does not fit is refused before a page is mapped.
- **The rest of the stack comes from the stack-growth fault**, unchanged:
  zeroed, writable, charged to the faulting cell's meter.
- **Growth on a fault holds the sharing lock when the cell shares tables.**
  A cell copied from another (fork, template) shares its page tables, and
  growing its stack makes the tables on the way private. That fault path
  now runs under `SHARING`, as copy-on-write and write-or-execute faults
  already do; it was missing, and lazy stacks make the path common in
  copies.
- **Tests.** Host: exact pages mapped for initial stacks of one, two and
  three pages, refusal with nothing mapped, and a property test over
  random `argv` and `envp`. In-kernel, on both architectures and on 1 and
  4 CPUs: frames charged at spawn grow by exactly one and two with longer
  arguments; a new cell, `deep`, fills 48 KiB of stack after its spawn,
  pauses, then fills 512 KiB more and checks everything, run through a
  fork, a template, eager and lazy resumes and a load of its snapshot's
  bytes, with every frame returned.
- **Benchmarks.** No new metric: `cell.spawn_insns`, `cell.run_insns`,
  `cell.suspended_bytes` and `cell.idle_bytes` measure it. Their baselines
  go down to the CI figures.

### Out of scope

- Mapping more than one page per stack fault (fault-around): one page, as
  before.
- Changing the stack limit, the guard page or where anonymous mappings go.

## Capabilities

- `cells`: a spawn maps exactly the stack pages its initial stack takes.
- `linux-abi`: stack growth from the first page below the initial stack,
  in a cell and in its copies.

## Impact

- `crates/rhizo-cell`: `build_stack` (layout first, then exactly the pages
  it needs), `STACK_PAGES` renamed `STACK_ARGS_PAGES`; host tests.
- `kernel/src/cell/slice.rs`, `kernel/src/cell/gang.rs`: the stack-growth
  fault under `SHARING` when the cell shares; `kernel/src/cell/fault.rs`
  comment.
- `cells`: `deep.rs`, in `cells/expected.rs` (also checked on Linux).
- `kernel/src/tests/stack.rs`: in-kernel tests.
- `bench/baseline.json`: lower figures only.
