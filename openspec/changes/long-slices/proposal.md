# Change: long-slices

## Why
The scheduler orders domains by when each would end its next slice, and takes
the longest slice so far for that. A slice ends at the second timer tick, but a
busy host can stretch one. The domains then wait longer for their turns than
two ticks ask for.

## What changes
- Time past two ticks counts in full and is not a slice, as work the kernel
  does for a cell is not (`count-answers`).
- The bound of a domain's time says so: two ticks, plus what the last slice of
  each domain ran past them.

## Impact
- Specs: `scheduling` (two requirements modified).
- Code: `crates/rhizo-sched/src/fair.rs`.
