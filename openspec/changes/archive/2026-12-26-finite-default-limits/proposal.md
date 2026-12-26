# Finite default limits

## Why

A cell started without limits has none (finding E9 of the security study):
`rhizo run`, `rhizo chat --python` and `rhizo run python-agent` give an
egress policy only. Measured in a VM of 256 MiB: one such cell takes 197 of
the 209 MiB free. From then on every new cell is refused, and the operator
cannot suspend the cell that did it, for want of memory.

## What Changes

- A cell without a memory limit may hold at most three times the memory it
  leaves free. One alone stops at 75 %. The next one, a copy included, may take
  three quarters of the rest.
- Nothing is set aside, so `rhizo fork N 3` works where it works today.
- `rhizo up` turns the rule on; `rhizo up --unlimited` leaves it off, prints
  so and records it.
- `rhizo ps --tree` shows it as a default. The audit record of a cell that
  ends by it names `--mem`.
- No default for CPU time, a CPU cap, a deadline, sockets or descendants.

## Capabilities

### Modified Capabilities

- `cell-hierarchy`: the rule.
- `control-plane`: the option, and what a user sees.

## Impact

- Code, once the design is approved: `crates/rhizo-cell/src/quota.rs`,
  `crates/rhizo-mm/src/cow.rs`, `crates/rhizo-abi/src/lib.rs`,
  `crates/rhizo-core/src/options.rs`, `kernel/src/memory.rs`,
  `kernel/src/cell/{fault,frames,live,services,snapshot}.rs`,
  `kernel/src/control.rs`, `cli/src/{args,main,tree}.rs`.
- No change to the snapshot format or the control protocol.
- A cell that must not fail still needs `--mem`, which sets its memory aside.
