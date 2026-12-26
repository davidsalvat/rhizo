# Copy a shared 2 MiB page in groups of parts

## Why

`cow-small-pages` (#273) split a shared 2 MiB page on its first write. It copies 4 KiB per write, and the rest of the page at the 8th copy (`PROMOTE`).

Issue #635 measured what that costs:
- **MicroPython's warm fork:** +4 to +8.5 % (`workload.python_warm_us`).
  - It writes 16 parts of one 2 MiB page in 3 groups of 64 KiB.
  - That is 8 faults before the page is copied whole, so each fork takes 2,124 KiB.
- **`cell.fork_touch_us`:** +6 to +52 %.

The count in #635 (run 51664067940) also shows who meets this path:
- MicroPython: 1 page, 3 groups of 64 KiB.
- Node: 5 pages, each written once or within one group.
- `fork_touch`: 50 MiB written whole.
- CPython, numpy and the agent's branches never write a shared 2 MiB page.

A probe that copied each write's aligned 64 KiB group cut MicroPython's fork from 2,124 to 272 KiB and its time by 18 to 40 %. Bytes per fork are agents per machine, the thesis of the project. A second probe (run 51668058798) chose 32 KiB groups with `PROMOTE` 6: MicroPython's fork takes 208 KiB and 33 to 42 % less time, and `fork_touch` costs 7 to 15 % more on the gated class.

## What Changes

- **The group is the unit of a copy after the first.**
  - A page's first write still copies 4 KiB, so `cell.large_write_bytes` stays 36 KiB.
  - From its second write on, a write copies the parts of its aligned group that are still shared (design D1).
- **`PROMOTE` counts groups.** It is the number of group copies after which the rest of the page is copied whole (D2). It is chosen from the run in #635, with MicroPython's margin stated.
- **No state per page:** the table itself tells which parts are private (D3).
- **Memory refusing a part stops the group.** That is never an error: the part written is always resolved first, and a cell is charged nothing new for anonymous parts (D4).
- **Which parts are copied, which only made writable, which left alone:** copies of copies, groups half private already, and clean parts of tracked cells (D5).
- **TLB:**
  - each part whose frame changes is cleared, flushed and written again (break before make);
  - all of a group's flushes sit between one pair of barriers on AArch64;
  - a part that only becomes writable is not flushed (D6).
- **Snapshots:** diff saves do not grow (clean parts are never part of a group), and the bytes of a forked cell's own frames grow only by what the group copied (D7). This meets `smaller-diffs` D1 (#497) in `resolve_walked`, and follows it (D8).
- **Metrics:**
  - `workload.python_fork_bytes`, `workload.node_fork_bytes` and `workload.agent_branch_bytes`: the memory one warm fork takes (D9).
  - `cell.large_write_bytes` is unchanged.

## Impact

- `crates/rhizo-mm/src/cow.rs` (`resolve_walked`, a group copy, `PROMOTE`).
- `crates/rhizo-hal` (`Tlb::flush_some`), `kernel/src/arch/aarch64/cpu.rs` and `kernel/src/cell/fault.rs` (`CellTlb`).
- The workload benchmarks (`kernel/src/cell/bench/workloads.rs`, `agent.rs`, `xtask`).
- Specs: `fork` (copy-on-write of a 2 MiB page, promotion) and `benchmarks` (bytes per fork).
- Starts after #497 (`smaller-diffs` D1), which changes the same functions.
