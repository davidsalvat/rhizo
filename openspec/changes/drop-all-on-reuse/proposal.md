# Change: Everything is dropped when a tag changes hands

## Why

On x86_64 a cell whose tag another cell had before, or whose rights shrank,
starts by dropping the translations of that one tag. The kernel will not
rely on dropping one tag any more. The reason is recorded in the security
notes when they are published.

## What Changes

- On x86_64, wherever the kernel dropped the translations of one tag, it
  drops every translation of the CPU: at a cell's first entry on each CPU,
  at the first entry after its rights shrank, and after a fork.
- `INVPCID` does it where the CPU has it, a change of `CR4.PGE` elsewhere.
- Switches between cells that ran before keep every translation, as now.

## Impact

- Affected specs: `cells`
- Affected code: `kernel/src/arch/x86_64/user.rs`
- Not covered: a page of a running cell is still dropped on its own
  (`INVLPG`).
- AArch64 does not change.
