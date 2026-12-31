# Design

## Context

Issue #635 has the figures. Each probe job alternated its builds on one machine, 3 rounds each. The probe branches are `probe-promote-*`, `probe-g64-p4`, `probe-g64-p6`, `probe-g32-p6` and `probe-635-count`.

| Run | What |
|---|---|
| 51523402685 | #273 against the commit before it |
| 51533548337 | `PROMOTE` 8, 1 and 2, and a 64 KiB group with `PROMOTE` 8 |
| 51664067940 | the parts each workload writes |
| 51668058798 | p8, g64 P4, g64 P6 and g32 P6 |

**The count** (51664067940): every write to a part of a split 2 MiB page in the last warm fork of each workload, keyed by the table entry, nothing promoted.

| Workload | Writes | Pages | Groups of 64 KiB per page | Of 32 KiB |
|---|---|---|---|---|
| MicroPython | 16 | 1 | 3 (0, 1, 2) | 4 (0, 1, 3, 4) |
| Node (no JIT) | 7 | 5 | 1 each (4 pages written once) | 1 each |
| CPython, numpy, the agent's branches | 0 | 0 | — | — |
| `fork_touch` (by its code) | 12,800 | 25 | 32 each | 64 each |

No measured program writes 4 to 7 groups of one page.

## D1. The group, from a page's second write

- **What a group is.** `GROUP` parts, aligned within the 2 MiB page: 8, so 32 KiB (the choice is in D2).
- **The first write** to a shared 2 MiB page splits it and copies the part written, as `split_large` does today.
  - A page written once, such as Node's four or the one byte a copy writes per request (`cell.large_write_bytes`), pays 4 KiB, not a group.
  - The probe copied the group at the split already, and paid for it: Node's fork took 2,284 KiB against 2,038, and `large_write_bytes` would grow by 60 KiB.
- **Every later write** in a split table (a copy counted in the entry above, as today) copies the part written, then the other parts of its group (`copy_group`). Which parts, D5 says.
- **The bytes it saves** follow from the count, not from a run (the probe copied the group at the split).
  - MicroPython's 16 writes become 3 or 4 faults, with no promotion: 272 KiB a fork against 2,124 (run 51533548337, g64 at the split; the second write's group covers the first part, so the bytes are the same).
  - A dense writer reaches `PROMOTE` in fewer faults.
- **Table frames.** Unchanged: one per split page, as today.

## D2. `PROMOTE` counts groups

- The count in the entry above (bits 52 to 58, `COPIES_SHIFT`) counts faults resolved in the table, as today. From the second fault on, each fault copies a group, so the count is one plus the groups copied.
- At `PROMOTE`, `promote` copies the rest and maps the page whole, with its checks unchanged.
- **The choice: 32 KiB groups (`GROUP` 8), `PROMOTE` 6.** It is the build that costs `fork_touch` least on the gated class while MicroPython keeps its margin (decided by the coordinator's rule).
- **The run:** 51668058798, x86_64. Three machines, each alternating p8 (main), g64 P4, g64 P6 and g32 P6, 3 rounds each. Each figure below is the median against p8 on the same machine; the ranges run over the four VMMs.

  | | EPYC 7763 | Xeon 6975P-C (gated) | Xeon 8370C |
  |---|---|---|---|
  | `fork_touch`, g64 P4 | −1.6 to +7.6 % | +10.9 to +27.6 % | +6.8 to +8.4 % |
  | `fork_touch`, g64 P6 | +0.6 to +16.3 % | +20.5 to +31.0 % | +13.5 to +16.2 % |
  | `fork_touch`, g32 P6 | −2.1 to +11.6 % | +7.4 to +15.1 % | +6.6 to +8.8 % |
  | `python_warm`, all three | −19 to −24 % | −38 to −42 % | −33 to −41 % |
  | `node_warm`, all three | −0.4 to +5.3 % | −1.5 to +1.8 % | −1.7 to +1.9 % |

- **Spread between rounds:**
  - p8's own `fork_touch`, on the 6975P-C: 4,856 to 7,040 µs.
  - g32 P6's: 5,424 to 7,693 µs.
  - On the 8370C the builds do not overlap: p8 9,204 to 9,657 µs against g32 P6 9,712 to 10,435 µs.
  - `python_warm` varies by less than 5 % within any build.
- **Unchanged by any build:** `agent_fork`, `numpy_warm`, `cpython_warm` and `resume_touch` stay within the spread of p8's rounds, as the count says they must.
- **Bytes per fork** (`rhizo-probe` lines; the same on every machine):

  | | p8 | g64 P4 | g64 P6 | g32 P6 |
  |---|---|---|---|---|
  | MicroPython | 2,124 KiB | 272 KiB | 272 KiB | 208 KiB |
  | Node | 2.0 to 2.5 MiB | 2.2 to 2.8 MiB | 2.2 to 2.8 MiB | 2.1 to 2.6 MiB |
  | Agent's branch | 2,239 KiB | the same | the same | the same |

- **Why g32 P6:**
  - It has the lowest `fork_touch` cost of the three on the gated class.
  - It gives MicroPython's fork its fewest bytes: 208 KiB, 10 times fewer than main.
  - MicroPython's margin is two groups: it writes 4 groups of 32 KiB, and the page is promoted at the 6th fault.
  - g64 P4 leaves a margin of one group, and costs more on the 6975P-C.
- **What it still costs.** `fork_touch` is +7 to +15 % on the 6975P-C and +7 to +9 % on the 8370C against main. A page written whole copies 5 groups part by part before it is promoted. That cost is the reason the pull request gives for that metric (rule 8).
- **Not measured yet: the group from a page's second write (D1).**
  - The probe copied the group at the split, so a dense page takes one fault more before the groups start.
  - The bytes the design gives for that rule follow from the count, not from a run.
  - Task 3.0 measures both before the code merges.
- **Architectures.** The probe ran on x86_64 only. AArch64's figures come with task 3.0.
- **MicroPython's margin.**
  - With 64 KiB groups it writes 3, so `PROMOTE` 4 leaves one group and 6 leaves three.
  - With 32 KiB groups it writes 4, so 6 leaves two.
  - The design states the margin of the build chosen.
  - No program measured then wrote 4 to 7 groups of a page, so the constant only separated MicroPython from dense writers. **This is no longer true:** a program compiled by Bun does, and its copies pay for it in memory (`add-bun-workload` D9).
- **The counts shared with `smaller-diffs`.** Its clean faults use the same bits (`JOIN`, `count_clean`). As there, the count only says when to look: `promote` and `join` each check the table itself.

## D3. No state per page

Which parts are private is in the table: an entry that is writable, or not copy-on-write, is the hierarchy's own. The group reads the entries of its parts: 8 words, one cache line. Nothing else is kept. Promoting on an adjacent group was ruled out by the count: MicroPython writes groups in a row.

## D4. Memory refused, and what a limited cell is charged

- **The written part goes first.** `copy_group` runs after the written part is copied and mapped. So the fault is resolved whatever the group gets.
- **The group never takes from the reserve, nor waits.** Its parts come from `Frames::alloc_spare`, new, whose default is `alloc_copy`: a part copied replaces a shared reference as the written part's copy does, and goes back with `free_copied`, so a family's meter (`Metered::alloc_copy`) counts it as it counts that copy.
  - In the kernel, `CopyFrames::alloc_spare` takes a frame only while memory is above its low mark (`memory::low()` false: free frames at least the kept frames plus `WATERMARK`).
  - It never drops the images kept loaded, and never waits for a balloon report, as `KernelFrames::alloc` does for a frame a cell asked for.
  - So a VM near its reserve stops copying groups at the low mark, before the reserve. Its writes keep copying one part each, from the reserve as today.
- **A refusal stops the group.** The first refused part ends it. The parts copied so far stay private. The rest stay copy-on-write, and are copied one at a time if written later. Never an error, never a fault left unresolved.
- **What stops many forks eating free memory.**
  - A group takes at most `GROUP − 1` frames per fault, only from the free memory above the low mark.
  - A copy of a shared anonymous part replaces a reference the cell was already charged for (`CopyFrames`, design D1 of `add-cell-quotas`). A limited cell's meter counted the whole 2 MiB page when it got it. So a group charges nothing new: the frames it takes are within what the cell is already charged for, and cannot bring it to its limit.
  - At worst, a cell holds `GROUP` times the parts it wrote, and never more than the 2 MiB pages its meter counts.
  - The page cache's frames are never in a split 2 MiB page: they are 4 KiB file pages.

## D5. Which parts of the group

For each other part of the group:

| The part's entry | What the group does |
|---|---|
| not valid | nothing |
| already writable (private, or written since a split) | nothing |
| not copy-on-write (read-only by `mprotect`, or kept) | nothing |
| write-or-execute | nothing (`resolve_write_wx` keeps those) |
| clean (`CLEAN`, a tracked cell's) | nothing: its first write must drop the mark itself (D7) |
| copy-on-write, frame shared | copied, mapped writable (D6 for the flush) |
| copy-on-write, frame no longer shared (the other holder copied or ended) | made writable in place, no copy, no flush |

- **Copies of copies.** A fork of a fork shares the frame with a count above 2: the part is copied, and one reference given back (`free_copied`), as for the written part.
- **A table a fork shares.** `walk_private` has made the table the hierarchy's own before the fault is resolved, as today.

## D6. Flushes and break before make

- **A part whose frame changes** is written in three steps:
  1. its entry is cleared;
  2. every such part of the group is flushed at once;
  3. the new entries are written, and only then is the old frame's reference dropped.

  A part read since the split may have a 4 KiB translation of the old frame. The SDM allows skipping an invalidation only where the R/W flag goes from 0 to 1, and here the address changes. The old frame can be freed and reused, so a stale read would read another cell's data. On AArch64, a change of output address needs break before make.
- **A part made writable in place** keeps its address, and only write permission is added: no flush.
  - On x86_64, a stale read-only translation can fault once more (the SDM's optional invalidation). The fault invalidates it, and `resolve_walked` finds the page writable.
  - On AArch64, a permission change needs no break before make. A stale translation's fault finds the page writable, and `resolve_write` then flushes the address (`fault.rs`: resolved without a flush).
- **`Tlb::flush_some(virt, parts)`,** with a bit per part of the group.
  - Its default calls `flush_page` per part, so x86_64 issues one `invlpg` each, as now.
  - On AArch64 it issues one `dsb ishst`, then a `tlbi vaae1is` per part, then one `dsb ish; isb`. That is the pattern #497 gives `flush_pages`.
  - `CellTlb::flush_some` holds the cell's other CPUs first (`Gang::hold_others`), as its `flush_pages` does.
- **Another thread of the cell writing in the group on another CPU.** The fault is resolved under the cell's lock, as every copy-on-write fault is (`SHARING`, the gang's lock), so a second fault waits for the whole group.
  - **Writes.** A write of the other thread to a part of the group finds the part copy-on-write, cleared, or read-only in its TLB. It faults, waits for the lock, and then finds the part writable: resolved with only a flush of its address.
  - **A part made writable in place, written through a stale read-only translation on another CPU.** The write faults on both architectures. The thread waits for the lock, finds the part writable (`resolve_walked`: already resolved), and `resolve_write` flushes that address (`fault.rs`: resolved without a flush), through `CellTlb`, so for every CPU of the cell. The write is then retried and goes to the cell's own frame, at the same address as before. On x86_64 the fault has already dropped the translation on that CPU; the flush covers the others.
  - **Reads.** A read in the window between clearing and the flush may use a stale translation of the old frame. That frame is shared, so no holder writes it, and it holds what the copy holds.
  - **On x86_64**, the other CPUs are kept out of the cell's code from the first flush until the lock is released (`hold_others`, the shootdown), as for one part today.
  - The group only widens the window from 1 to `GROUP` entries. No entry is ever seen half written: each is one aligned 8-byte store.

## D7. Snapshots

- **Diff saves do not grow.**
  - A diff writes the pages without `CLEAN`.
  - The group never touches a clean part (D5), so a part that was not written keeps its mark, and its first write drops it through today's path.
  - A part copied by a group in a cell that is not tracked has no mark to lose.
  - Where a tracked cell's shared 2 MiB page is split by `split_large`, its parts already lose `CLEAN` at the split (D3 of `smaller-diffs`), so its next diff holds the whole 2 MiB with or without groups. Clean parts meet a group only in a table `split_clean` made, then shared by a fork (D8).
  - So the choice between 64 and 32 KiB does not depend on diff saves.
- **Full saves and copies.**
  - A capture refers to frames other holders share instead of copying them. A group's parts are the cell's own, so the cell's own bytes in a snapshot grow by exactly what the group copied.
  - That is the figure D9 measures per fork, and the only one that differs between 64 and 32 KiB.
- **Restore** maps what was saved. A restored cell's tables hold no group state (D3).

## D8. With `smaller-diffs` D1 (#497)

- **The order.** #497 splits a clean 2 MiB page the cell alone holds (`split_clean`), counts clean faults in the same bits, and joins at `JOIN` = 32. It changes `resolve_walked`, `split_large` and `fault.rs`, which this change changes too, so this one starts after it.
- **Where the two meet:**
  - **A table `split_clean` made, then forked:** its parts are clean and shared. A write copies the part written (today's path). The group skips the other clean parts (D5). A `PROMOTE` reached by the shared count tries `promote`, which gives up on clean entries and sets the count to full. That is safe, and only stops a later join.
  - **A page `split_large` split:** its parts carry no `CLEAN` (D3 of `smaller-diffs`), so a group copies them as for any cell.
  - **`flush_pages`** with one barrier pair, from #497, stays for runs of pages. `flush_some` is for the parts of one group, not in a row.

## D9. Bytes per fork (rule 7)

- `workload.python_fork_bytes`, `workload.node_fork_bytes` and `workload.agent_branch_bytes`: the most frames in use during one warm fork above what was in use before it, times 4 KiB.
  - The median of the warm rounds; for the agent, divided by its 3 branches.
  - Kept by the scheduler's end of a slice as the lowest free count, as the probe did.
- Deterministic on one build in the probe: MicroPython 2,124 KiB in every round on every machine, and the agent 2,238 to 2,241. Node varies between 2.0 and 2.5 MiB with when its own threads end, so it is shown, not gated.
- Lower is better. Their baselines come in the next baseline pull request.

## Alternatives

- **The whole 2 MiB on the first write** (p1): `fork_touch` −12 to −27 %, but Node +11 to +25 % and 10.2 MiB a fork against 2.0, and no fallback when no 2 MiB block is free. Out.
- **`PROMOTE` 2 with 4 KiB parts:** about the same as 8. Out.
- **A group at the split:** +60 KiB to every page written once. Out (D1).
- **Promote on an adjacent group:** MicroPython writes groups in a row. Out (D3).
- **The AArch64 contiguous bit**, which would need 64 KiB groups: one TLB entry instead of 16. x86_64 has nothing like it, and one rule for both architectures is preferred unless the gain is large (decided by the coordinator). Left for a change of its own, if a measure asks for it.
