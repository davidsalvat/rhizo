# Design

## D0. Where the scans were

Read from the code at `88dcd13` (main after #181), on the paths of the
server load's host operations (`kernel/src/workloads.rs`: every 10 ms
the host kills the last fork, suspends and lazily resumes the next
worker, and forks a computing one):

| Operation | Scan (file:line at `88dcd13`) | Over |
|---|---|---|
| fork | `Host::copy_handles` collects the source's cell handles (`kernel/src/cell/held.rs:184`); `Grants::inherit` counts what it keeps, checks each copy holds nothing, then walks the source's grants (`crates/rhizo-cap/src/grants.rs:852`, `:860`, `:870`) | every grant, three to four times |
| fork with handles | `Grants::inherit` then runs the exposure check, whose `Flows::new` copies every grant and sorts the copy twice (`grants.rs:1141`) | every grant, `O(n log n)` |
| kill (end of a cell) | `Grants::cell_gone`: `object_gone` over every slot, then every slot again for what the cell held (`grants.rs:807`, `:819`) | every slot, twice |
| suspend | `Host::handles_of` walks the table for the cell's cell handles (`held.rs:91`) | every grant |
| resume | `Grants::rekey` rewrites holder, grantor and object over every slot (`grants.rs:951`); `Host::handles_back` collects the cell's cell handles (`held.rs:145`); `Channels::rekey` and `Channels::owned` walk every channel slot (`crates/rhizo-cap/src/channels.rs:311`, `:320`) | every grant, twice; every channel, twice |
| every new grant | `Grants::valid` counts the holder's handles over the table (`counts`, `grants.rs:307`), then the exposure check (`Flows::new`, as above); `holds`, `transfer` and `rehome` look for a holder's grant over the table (`:629`, `:570`, `:645`) | every grant |

The server load at 10,000 cells holds 4,000 endpoint grants (2,000
channels the host made, one per pair), so each of these walked 4,000
slots of about 120 bytes: the rise of `density.fork_us`,
`density.kill_us` and `density.suspend_us` that design D5 of
`add-cell-hierarchy` recorded.

## D1. Sorted pairs by holder, object and grantor

| Option | Lookup of a cell's `k` grants | Add or remove a grant | Fallible allocation (design D19 of `add-cell-hierarchy`) | Code |
|---|---|---|---|---|
| Scan (before) | `O(n)` | `O(1)` | — | — |
| `BTreeMap` from key to grants | `O(log n + k)` | `O(log n)` | no: a node split allocates and aborts on failure | small |
| Intrusive lists in each grant, heads in a map from cell to head | `O(k)` plus finding the head | `O(1)` plus a head's insertion | the heads' map, as below | six links per grant and a map of heads |
| **Sorted `Vec<(key, grant)>` per index (chosen)** | `O(log n + k)` | `O(log n)` search, a move of the entries after it | yes: `try_reserve` with the slots, before anything changes | three vectors, three helpers |

The chosen index keeps each pair `(key, grant number)` sorted, so a
key's grants are one contiguous run found by two binary searches, in
grant-number order: every loop that went over the slots in order goes
over a cell's grants in the same order, and what the kernel is told
(`gone`, the pairs `inherit` and `copy_endpoints` return) comes in the
same order as before. Adding or removing a pair moves the entries after
it: 8 bytes each (12 by object), a block copy of at most 32 KiB at 4,000
grants, about a tenth of one scan's instructions, and only when a grant
comes or goes. Cell identifiers are fresh and increasing, so a resumed
cell's pairs go at the end of the holder index.

- **Holder** (`by_holder`): a cell's grants (its handles, its bounds,
  `held_by`, `holds`, the end of a cell, inheritance, the exposure
  check's edges from a cell).
- **Object** (`by_object`): the grants on a cell, an endpoint or an
  accelerator (the end of a cell or an accelerator, the exposure check's
  edges into a cell and between holders of one endpoint, the host's
  accelerator budget).
- **Grantor** (`by_grantor`): only `rekey` needs it, and never for the
  host, which is left out: the server load's 4,000 grants are all the
  host's.

The indices are derived data: built by `insert` and `release`, the only
two places a grant enters or leaves a slot, and moved by the only two
operations that change a grant's keys in place, `rehome` (holder) and
`rekey` (holder, grantor, object). `room(n)` reserves `n` pairs in each
with the slots, so the insertions after it never allocate; `rehome` and
`rekey` take a pair out before putting it back, which needs no room. A
revocation, an unlink and the end of a cell only remove pairs, so they
still never allocate and never fail. Nothing records them: a snapshot
records a cell's handles (format version 12, unchanged), and the table
it is resumed into rebuilds its pairs as it grants.

`Grants::check` (run by every property test after every operation)
compares each index with what a scan of the slots computes. The new
property test `indices_match_a_full_scan` adds received handles moved
to another holder and cells rekeyed to the existing operations, and
checks `held_by` and `Channels::owned` of every cell against a scan.

The exposure check now reads the flow edges through the indices, plus
the grants about to be added (a handful: those of one request, or the
copies' inherited handles), instead of building `Flows` from a sorted
copy of the table: it costs the cells it reaches, and no longer
allocates the copy.

## D2. Channels by owner

A resume moves the channels the cell made to its new identifier and
counts them for its memory (`Channels::rekey`, `Channels::owned`), two
walks over every channel slot (about 200 bytes each: two queues of three
`VecDeque`s). `Channels` keeps `(owner, channel)` pairs sorted the same
way (the host's channels included, so `owned(HOST)` keeps its meaning),
added by `create` with room reserved first, removed when a channel ends
(`close`), moved by `rekey`. The same three helpers serve both
(`under`, `put`, `take` in `crates/rhizo-cap/src/lib.rs`).

## D3. The benchmark

No metric measured a host operation on a cell among a full table: the
cell benchmarks run with no grants, and `density.*` are timings under
the server load, with no instruction count. `rhizo-crowd` (in
`kernel/src/cell/bench/cells.rs`) makes 16 `idle` cells, each holding
200 cell handles (the message right) on the next and the ends of 400
channels between pairs of them: 4,000 grants, as many as the server load
at 10,000 cells, and 400 sockets. An `idle` cell holding a cell handle
on the first and a channel to it is then forked into one copy (which
inherits the handle, so the exposure check runs), the copy killed, and
the cell suspended and resumed lazily, 21 times; the medians are
`cell.crowded_{fork,kill,suspend,resume}_us`, and under `-icount`
`cell.crowded_*_insns`.

Placement: after the loopback and snapshot figures and before the
language runtimes. Before the runtimes, so the AArch64 job, which stops
at its 60 s limit in them, counts it (change `gate-aarch64-resume`).
After the loopback figures, because the sockets its channels leave in
the kernel's socket table changed `cell.loopback_rtt_insns` by 24
instructions on x86_64 when it ran before them. The benchmark's host
is the only one with handles, so once it is dropped the kernel's
"handles were ever made" flag is cleared (`no_handles_left`, built only
in `bench-cell`): the figures after it measure what they measured
without it, every cell end still skipping the handle path.

## D4. Results

Instruction counts (`cargo xtask bench --icount-only`, exact), main with
this change's benchmark applied against this change:

| Metric | AArch64 `qemu-virt-icount` | x86_64 `qemu-microvm-icount` |
|---|---|---|
| `cell.crowded_fork_insns` | 1,196,212 → 34,531 | 1,269,040 → 33,399 |
| `cell.crowded_kill_insns` | 121,519 → 13,666 | 103,740 → 12,167 |
| `cell.crowded_suspend_insns` | 122,911 → 77,433 | 126,635 → 80,355 |
| `cell.crowded_resume_insns` | 123,547 → 15,099 | 121,371 → 15,403 |

The fork was dominated by the exposure check's sorted copy of the table
(D0); the suspend that is left is the snapshot of the cell's memory and
files.

Every other `-icount` figure is within 2 instructions of main on
x86_64 and within 0.02 % on AArch64 (`workload.cold_insns` 214 fewer of
36.5 million, `cell.file_write_read_insns` 107 more of 7.6 million,
`workload.wasm_cold_insns` 50 more of 450,000), except AArch64
`cell.loopback_rtt_insns`
(7,393 → 7,421, +0.38 %) and `cell.tcp_resume_insns` (46,120 → 46,134,
+0.03 %), both under the +2 % gate. That shift comes with the
benchmark's code, not the kernel's: main with only this change's
benchmark applied counts the same 7,421, and this change without the
benchmark's channel calls counts main's 7,393; the benchmark runs after
those figures, so it is code placement in the AArch64 image, not work.
x86_64 counts main's. The AArch64 job of this change's CI run, which builds on an ARM
runner, counts main's 7,393 for `cell.loopback_rtt_insns`, and
`cell.crowded_{fork,kill,suspend,resume}_insns` of 34,528, 13,664,
77,888 and 15,088; the x86_64 job counts the figures above.

The server load (`cargo xtask bench --workload server --runs 1 --vmm
qemu-virt --no-reference`, AArch64 under TCG on a shared 4-CPU host
without KVM, two runs each, main then this change, interleaved):

| Metric | 1,000 cells | 10,000 cells |
|---|---|---|
| `density.fork_us` | 79, 50 → 60, 42 | 135, 138 → 71, 74 |
| `density.kill_us` | 89, 68 → 69, 50 | 181, 187 → 83, 82 |
| `density.suspend_us` | 269, 221 → 230, 185 | 283, 284 → 208, 210 |
| resume (breakdown `resume_ns`) | 119, 96 → 90, 79 | 199, 209 → 83, 86 |
| `density.ops_per_s` | 4,518, 4,553 → 4,551, 4,559 | 9,325, 8,779 → 11,272, 11,523 |
| `density.cell_bytes` | 35,500, 35,577 → 35,512, 35,573 | 28,568, 28,564 → 28,584, 28,587 |

At 10,000 cells the host's operations cost about what they cost at
1,000; the timings under TCG on a shared host vary by a third between
runs. `density.cell_bytes` grows by 16 to 20 bytes per cell at 10,000
cells (0.06 %): the indices, 28 bytes per grant and 8 per channel.

`bench/baseline.json` is not changed here (another pull request holds
it): the new metrics have no baseline, and no gated metric gets worse
beyond the AArch64 shift above. The coordinator adds the `cell.crowded_*`
baselines from this change's CI run.

Left as they were, off the measured paths: `Grants::admits`, run when
the tree changes around cells (a move), still checks every grant for
control flowing up; `Net::grant_gone` still walks every socket for those
of a grant that goes, which the end of a cell holding endpoints pays
(not the forks the load kills); `Grants::iter` is still how the control
kernel lists every grant (`grant_list`), which is a listing of the
table.
