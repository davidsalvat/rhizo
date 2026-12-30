# Change: pay-by-the-new-cap

## Why
When a capped cell ends, each child it leaves takes an even part of what the
cell owes, and an even part of its cap (`owe-cap-overrun` D3,
`bound-promotion` D3). The debt was handed down at once, but a child with a cap
of its own went on paying by that one until the shares were computed again: at
the end of the walk, where an end is applied by parts, or once there is memory
for them. Its old cap is never the smaller one, so the child owed its part for
less time than its new cap says.

## What changes
- A cell that is kept pays its part by its new cap from the end on, and so what
  it owes itself.

## Impact
- Spec: `cell-hierarchy`, one requirement more.
- Code: `crates/rhizo-sched/src/fair.rs`, where the debt is handed down.
