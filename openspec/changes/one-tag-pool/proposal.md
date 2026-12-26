# Change: One pool of address-space tags for the machine

## Why

Each `Host` handed out address-space tags (ASIDs, PCIDs) from a pool of its
own, from 1 on, while a CPU's TLB is one for all of them. Cells of two hosts
alive at once can then get the same tag. A control kernel has one host; the
in-kernel tests and benchmarks sometimes have two.

## What Changes

- The pool belongs to the kernel, not to a host.
- In-kernel test builds check at every entry into a cell that does not flush
  that no other cell had the tag on that CPU since.

## Impact

- Affected specs: `cells`
- Affected code: `kernel/src/cell.rs` (the pool), `kernel/src/cell/{host,sched,snapshot}.rs`
  (taking a tag and giving it back), `crates/rhizo-sched`.
- No lock more on the path that switches between cells: a tag is taken as a
  cell is made and given back as it ends.
