# Working method

What was measured and tried about how changes reach main. The rules are in
[AGENTS.md](../AGENTS.md), "Working with many PRs"; this file says why, so
that nothing is tried twice or forgotten. It is reviewed weekly, newest first.

## 2026-12-27

**Where the time went**, over the last 500 CI runs (24 to 27 December):

- 48 runs of joined changes: 14 green, 15 failed, 19 replaced by a newer push.
- A green run that boots VMs takes 25 minutes (median), up to 83.
- Eleven groups of finished changes had piled up. Several of the failures
  that followed came from changes that had passed alone, and could be
  reproduced on the working machine, so before a push.

**What collides**, over the 396 merges since 10 December: 128 had conflicts, in
301 files, a third of them in ten: `crates/rhizo-abi/src/lib.rs` (18),
`kernel/src/cell/snapshot.rs` (14), `AGENTS.md` (14, in its code map),
`kernel/src/control.rs`, `crates/rhizo-fs/src/lib.rs`,
`kernel/src/cell/tree.rs` (9 each), `xtask/src/control.rs`,
`kernel/src/tests/smp.rs` (8 each), `crates/rhizo-cell/src/quota.rs` and
`kernel/src/cell/sched.rs` (5 each).

| Tried | Result | Decision |
|---|---|---|
| [Mergiraf](https://mergiraf.org) 0.20, on those 301 files | 107 solved: 80 exactly as by hand, 27 otherwise. Of the nine read, most lacked what the merge by hand had adapted to the other side | Used, its result read and tested. A tool run by hand, not a dependency (GPL-3.0: none of its code is copied) |
| `git rerere` | 307 conflicts, 301 different ones: they hardly repeat | Discarded |
| [Stacked pull requests](https://docs.github.com/en/pull-requests/get-started/about-stacked-prs) | The API answers for this repository; no stack made yet. Every layer runs the checks | For changes that need each other, two to four |
| [Merge queue](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue) | Needs a repository owned by an organization | Not available; `train-*` branches do its work |
| [Weave](https://github.com/ataraxy-labs/weave), a merge driver by function for several agents (MIT or Apache-2.0) | Not tried | Next review |

**Failures that were not the change's**, over the last 700 CI runs (23 to 27
December): 76 runs had a failed job, and at least 13 of them passed later on
the same commit. Most of those tests had been repaired one by one, each after
it had failed in a pull request. The one of that day,
`rare_bus_locks_cost_a_cell_little`, was measured on 12 machines of GitHub: no
delay in 576 rounds on idle ones, and failures beside six busy loops, also
where the kernel did nothing. Stopping the VM at random on the working machine
had shown nothing, and neither had busy loops there, as its CPU lacks what the
test is about. Not all of them were the machine's: one read again fits a fault
of the kernel, output dropped while memory was under report, mended later that
day (`captures-wait-for-reports`). So: the rules "A test does not time the host" and "A failure is
the code's until shown otherwise", and the tests beside busy loops every night.

**Split**, one concern per file, by moving whole functions: the first of the
list and the next six with more than 700 lines. The largest left are
`xtask/src/control.rs` (its `check` is one function of 2,600 lines) and
`crates/rhizo-abi/src/lib.rs` (the dispatch of calls, 1,200).
