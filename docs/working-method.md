# Working method

What was measured and tried about how changes reach main. The rules are in
[AGENTS.md](../AGENTS.md), "Working with many PRs"; this file says why, so
that nothing is tried twice or forgotten. It is reviewed weekly, newest first.

## 2026-12-28

One day after the first entry (21 hours), so these are first signs, not a
trend.

| | Before (10 or 24 to 27 December) | Since |
|---|---|---|
| Merges a day | 23 | 47 in 21 hours |
| Joined runs green | 14 of 48 | 33 of 47 |
| A green joined run | 25 minutes (median), up to 83 | 9 minutes, up to 18 |
| Merges of branches with conflicts | 128 of 396 | 10 of 65 |

From opening the pull request to its merge: 18 minutes (median), 1.9 hours for
one in ten. That is no measure of the work, as many were opened when finished.

**Joined runs that failed: 11**, two of which passed on their re-run.

- Three were not the change's: tests that raced the kernel (#959, #960), one
  that counted what happens in 500 ms, and one of the control kernel (#946).
- Two were lints, which this machine can run.
- The other six came from the changes, from how they met, or were not traced.

**Main's timing runs: 17 of 34 failed, and most were right.** This entry first
said that they were mostly the machine's. Read against the runs of 20 and 21
December, on the same class of machine:

- Four were a real break: the benchmarks' kernel panicked from #890 to #903.
- Six are of one class of machine, on which `cell.suspend_p90_us`,
  `workload.agent_fork_us` and `cell.spawn_us` moved as a whole. Those are
  losses, small ones added up over days. #971 mends part of the second.
- Six failed on `control.roundtrip_us` or `cell.switch_untagged_ns` alone. The
  second is a wait the VMM imposes. The first began on 26 December, with the
  same runner image and VMM: a commit is being looked for.
- So a red run on main gets an owner the day it comes, as a failed test does,
  and "it is the machine" needs the same proof as "it is the code".

**The rules.**

| Rule | Followed? |
|---|---|
| Four at most in a group | 36 of 40 groups, 22 of them with one change. The largest had eight |
| The joined tree is tried here first | Not always: both lints got through. One is not in `cargo xtask check`, which now runs it (`bench-cell`) |
| Changes that need each other are a stack | Not used: each lane went on top of its own branch, and opened the next pull request after the merge |
| Conflicts go through Mergiraf first | Not used since: it is not installed on the machine of these days, and there were ten |
| One lane, one agent | Yes. What still collides is within a lane: `kernel/src/tests/walks.rs` and a change's `tasks.md` (3 each) |

A slip of the shared machine: a lane's script was written over by another's, so
one run tested the wrong tree. A script now has its lane in its name, and
prints the tree and commit it tests.

| Looked at | Result | Decision |
|---|---|---|
| [Git 2.54](https://github.blog/open-source/git/highlights-from-git-2-54/) to [2.56](https://about.gitlab.com/blog/whats-new-in-git-2-56-0/): `git history`, `git replay --linearize` | They rewrite history, which the rules forbid on shared branches | Discarded |
| Git 2.56: `git branch --delete-merged` | Goes by what main contains. Merges here are squashed, so it finds none | Discarded |
| Stacked pull requests, [out of preview since October](https://flaviocopes.com/github-stacked-prs/) | Every layer runs the checks | Kept for two to four changes that need each other |
| [Weave](https://github.com/ataraxy-labs/weave) | Not tried: the environment of the agents refused to install it | Dropped: with 10 conflicts in 65 merges it has little to save |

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
