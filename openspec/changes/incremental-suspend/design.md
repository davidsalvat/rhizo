# Design

Given by the coordinator:
- specs first, in this change;
- snapshot format version 18 was reserved for this change if it needed
  one; it needed none, and the later on-disk diff (D7) takes version 20
  (decided by the coordinator: 18 goes to a CPU-profile change, 19 to
  signals);
- tell the coordinator before touching `kernel/src/cell/{live,sched,host}.rs`;
- new metrics for the diff size, the suspend time and its 90th
  percentile, on both architectures;
- re-measure with `compare.yml` at the end and update
  `docs/comparison.md`.

Decided by the coordinator on the proposal (#280), as recommended:
- D2 (a): suspend moves the frames, as kind-1 references, with no copy;
- D3 (a): resume gives them back mapped as they were, with one
  requirement: a frame another holder shares after the suspend comes
  back copy-on-write, never writable in place;
- D7 (a): the on-disk diff is a later change, with version 20 reserved
  for it (first 18; moved to 20 by the coordinator);
- the moved frames count against the cell's quota while it is suspended
  (D5);
- `laptop.memory_bytes` and the density metrics must not get worse (D8).

The options weighed are kept below each decision.

## D1. The suspend tail, measured

**Method.** A diagnostic branch (`diag-suspend-tail`, never to merge)
printed every suspend sample of `bench=compare` with its parts:
- `before`: taking the cell and the size check;
- `finish`: pages still pending from the lazy resume;
- `capture`: `Snapshot::capture`;
- `end`: freeing the cell;
- the physical address of the snapshot's heap buffer.

It also ran the seven suspends three times per boot: on the agent
spawned for the loop, then on two fresh agents, all in the same boot.
It ran with `compare.yml` (run 50720319074, KVM, runner class
`amd-epyc-9v45-96-core-processor`, Firecracker VMM) and under QEMU TCG
on AArch64 locally.

**Result (KVM).** In every boot, at both sizes, exactly the first two
suspends are slow. All of the extra time is in `capture`:

| | Samples 1 and 2 of a boot | The other 19 samples of the boot |
|---|---|---|
| 16 MiB | 31.4 to 45.9 ms | 0.63 to 1.05 ms |
| 128 MiB | 282.4 to 293.0 ms | 7.0 to 9.3 ms |

- **Fresh guest memory.** The first sample of the second and third
  rounds, a new agent in the same boot, is fast (7.2 to 7.6 ms at
  128 MiB). So the cost belongs to the memory, not to the cell or to
  its first suspend.
- **Two heap buffers.** The buffers alternate between two physical
  addresses, 128 MiB apart (0x08f18000 and 0x10f4d000 at 128 MiB).
  Each one is new guest-physical memory the first time it is written,
  and KVM backs it on the first touch: about 8.5 µs per 4 KiB page
  (282 ms over 32,768 pages; 31 ms over 4,096).
- **Why two.** The agent never touches 164 KiB of its pages (`pending`
  in every sample after the first). So its lazy resume never finishes
  on its own, and the old snapshot is still in the heap while the next
  one is captured.
- **Why the 90th percentile always lands on one.** Two slow samples of
  every seven are 6 of the 21 samples the comparison takes. The 90th
  percentile is always one of them.

Under TCG at 128 MiB the same two samples are slower too (125 to
133 ms against 78 to 98 ms), with less contrast because the copy itself is slow there.

**Cause.** Suspend copies every page into a new heap buffer as large as
the cell. On a VM whose host backs memory on first touch, the first
buffers of a boot pay for faulting that memory in. A cell holding its
memory for a long time also holds two copies of it while the old
snapshot waits for its last pages.

**Fixes considered.**

- **Suspend copies nothing (D2).** No buffer, so no fresh memory and no
  second copy. Recommended: it is also what makes suspend incremental.
- **Drop the old snapshot before capturing.** This halves the slow
  samples but keeps the first one and the 128 MiB copy. Already implied
  by D2.
- **Touch all guest memory at boot.** About 1.1 s for 512 MiB at
  8.5 µs per page, paid on every boot, and it backs memory the host may
  never need. Rejected.
- **Warm-up samples in the benchmark.** This hides a real cost: a
  freshly booted machine's first suspends are slow. Rejected (rule 9).

## D2. Suspend moves the cell's frames into the snapshot

`Snapshot::capture` copies each page the cell holds alone into the heap,
and refers only to read-only frames shared with another holder (archive
`2026-11-21-add-shared-snapshots`, D1). Now, when the caller ends the
cell right after (suspend), capture refers to every page instead, except
the wipe ranges, which are still captured as zeros:
- it takes one more reference to each frame (`try_share`);
- the cell's teardown then drops the cell's own reference;
- each frame ends with one holder, the snapshot.

The records are the existing kind 1, a frame the snapshot refers to. A
frame whose count is full is copied, as today.

The heap then holds:
- the header, threads and records (24 bytes per mapping);
- the files, sockets, handles and tree sections.

Suspend does work in proportion to the mappings, not the bytes. For the
agent at 128 MiB, mostly 64 mappings of 2 MiB, it should take tens of
microseconds instead of 7 to 9 ms. That is an estimate for task 2.1 to
confirm.

`template_snapshot` keeps today's rule: the template stays alive, so
capture must not take its private writable frames. It passes "the cell
stays" to capture.

**How suspend stores pages. Decided by the coordinator: (a).**

- **(a) Move frames (recommended).** No copy and no buffer; it fixes the
  tail (D1) and the size, with no format change. One cost: a suspended
  cell's memory stays in frames rather than in one heap block, so
  `heap_bytes` no longer measures a snapshot (D8).
- **(b) Keep copying, into heap memory set aside and touched at boot.**
  This fixes only the tail, still copies 128 MiB, and costs memory up
  front. Rejected.
- **(c) Track dirty pages and copy only those.** The previous snapshot
  would need its own copy of every page to be a base, which doubles the
  memory. It also needs the accessed and dirty bits reset on every page
  at each suspend. Rejected: (a) gives the same diff with no copy at all
  (D4).

## D3. Resume moves them back

A frame the snapshot alone holds, its count showing no other holder, is
given back to the resumed cell:
- it is mapped with the page's own permissions, writable if it was;
- the snapshot's reference becomes the cell's;
- the record is marked as given away, so dropping the snapshot does not
  release it.

There is no copy, and no copy-on-write fault on the first write.

An eager resume maps every frame before the cell runs. A lazy resume
maps none: each frame comes back on the first touch of its page, as a
page held as bytes does, and is counted against the quota from then on.
Mapping them all at a lazy resume was measured and rejected: it raised
`cell.resume_insns` from 2,672 to 12,421 on AArch64.

Frames shared with another holder (template pages, the page cache) are
mapped copy-on-write, as today. Pages held as bytes (snapshots read from
files) are restored by copy, lazily or eagerly, as today.

`Snapshot::restore_page` takes `&mut self`, to mark the record given
away. Its only kernel caller, `Lazy::page_in` in `live.rs`, already
holds the snapshot mutably, so that file's text does not change. When a
snapshot holds no page as bytes, `Host::restore` maps all of its pages
at resume (`Lazy::finish`, through the existing eager path in
`snapshot.rs`). There are no faults to take and nothing to copy, so
waiting for touches gains nothing.

**Shared after the suspend (decided by the coordinator).** The
snapshot may gain holders between suspend and resume: a template made
from it, copies of it, a view. Each takes its own reference to the
frames. Resume therefore checks the count of each frame when it maps
it, not when the snapshot was taken: a frame with any other holder is
mapped copy-on-write, never writable in place, so a write of the
resumed cell never reaches another holder. An export copies contents
and takes no reference. A test covers it: suspend, copy from the
snapshot, resume the original, write, and the copy does not see the
write.

**How resume maps a moved frame. Decided by the coordinator: (a).**

- **(a) Give it back, mapped as it was (recommended).** Resume does work
  in proportion to the mappings, and the cell writes with no fault.
- **(b) Map it copy-on-write, lazily, as a shared frame is mapped today.**
  This needs no `restore_page` change. But it costs a fault on every
  first touch and a copy-on-write fault on every first write. While a
  page stays pending, every write also copies, because the snapshot
  still holds the frame. With 2 MiB pages, that copy is a split
  (`cow-small-pages`).

## D4. What "incremental" means, and how it is measured

With D2 and D3, a second suspend after a resume copies no page. It
stores only what the cell wrote since, in one of two forms.

- **The previous snapshot was resumed and dropped (the default).**
  - The frames went back to the cell (D3), and the cell wrote in place.
  - The second suspend moves them again.
  - The new memory it takes is its records and sections.
- **The previous state is still held.**
  - Cases: the cell was copied from a template, or `freeze` made it a
    template that was copied, or a snapshot still refers to its frames.
  - A page the cell wrote since is a private 4 KiB copy
    (`cow-small-pages`); every other page is shared.
  - The second snapshot holds alone exactly the pages written, and
    refers to the rest.
  - That path works today. On the diagnostic branch, under TCG, the
    second suspend of a copy of a 128 MiB template that answered one
    request took 2.3 to 3.1 ms and 39.6 KiB of heap. The full suspend
    took 76 to 143 ms. With D2 its heap shrinks further.

**The diff size** is the heap bytes of the second snapshot plus the
bytes of the pages it copied. Its parts:
- under D2, no pages are copied except wiped ones, so this is the
  snapshot's new memory;
- the pages the cell wrote are counted when they were written (copied
  from a shared page), not again at suspend.

The comparison measures it as Firecracker's diff is measured (D8):
1. suspend;
2. resume;
3. one request (the agent writes one byte);
4. suspend again, timed, and its size taken.

Firecracker's diff file holds the written pages and the device state,
on top of a base file on disk. Rhizo's second snapshot holds its
records and sections, and the cell's pages stay in frames it now holds.
`docs/comparison.md` says this in its reading.

## D5. Accounting

Today a snapshot's heap bytes stand where the cell's frames stood.
Suspend checks they fit (`may_take`), and what the cell's memory limit
leaves stays set aside for it (`held_aside`, D4 of `add-cell-hierarchy`).
With moved frames:

- **Suspend needs room only for the heap part.** The size check counts
  the bytes it will copy (wiped pages, frames whose count is full) and
  `2 ×` the pending pages held as bytes, as today. The frames are
  already counted.
- **The moved frames count against the cell's quota while it is
  suspended (decided by the coordinator).** The cell's meter keeps
  counting them through the suspend, and the set-aside stays as it is:
  the frames the snapshot holds plus the reservation still equal the
  cell's limit, so no one else can take that memory and the cell gets
  no more than its limit back.
- **Resume charges the cell for every frame given back to it (D3).**
  Under `Lazy::finish` this may go past the quota, as restored pages do
  today: they were the cell's already.

  The charge is required. Without it, a cell resumed from a moved
  snapshot would hold frames its quota never counted (finding S30 class
  in `docs/security.md`). A test checks that a resumed cell's quota
  usage equals what it was at suspend.

## D6. Domains and export

**Domains.**
- `Snapshot::move_to` copies the contents of frames that are neither
  public nor of the new domain.
- A frame the snapshot alone holds belongs to no domain but the
  snapshot's own. The kernel's `keep` for a move (`Host::moved`) now
  also keeps frames no one else holds, so moving a suspended cell does
  not copy its memory.
- Frames it shares with its old domain are copied, as today (spec
  "Frames a snapshot refers to stay in the domain").

**Export.**
- `export` already writes a referred frame's contents in place of the
  reference, so export is unchanged.
- `from_bytes` still refuses kind-1 records.

## D7. A diff on disk

D2 to D4 make the in-kernel suspend incremental. A snapshot exported to
a file is still whole.

The v16 format already expresses a file as a delta of a base. Pages
equal to the base's are BASE records, kind 2, and the base's digest
ends the tree section. But the kernel resolves a base only among module
templates.

**The on-disk diff. Decided by the coordinator: (a), version 20 is
reserved for the later change (it was 18; the coordinator gave 18 to a
CPU-profile change and 19 to signals).**

- **(a) Not in this change (recommended).**
  - The comparison's losses are the in-kernel suspend's size, time and
    tail. Firecracker's diff is what its suspend writes; Rhizo's
    suspend writes no file.
  - A later change can add `export` as a delta of an earlier export. It
    would choose pages by frame identity with a kept snapshot, without
    comparing bytes, and would take version 20 if the base lookup needs
    a new field.
  - Version 20 stays reserved for it, or is given back.
- **(b) In this change, with version 18.**
  - An export names a previous export of the same cell, by digest, as
    its base.
  - Loading resolves the base among the loaded snapshots as well as
    the modules.
  - This adds the control-plane work (keeping the base file on the
    host) and doubles the change's size.

## D8. Metrics

**`cargo xtask bench`, both architectures:**

- `cell.suspend_us`: unchanged definition, the median of 14 suspends of
  `ballast` (8 MiB written).
- `cell.suspend_p90_us` (new, timing): the 90th percentile of the same
  14 samples, the first suspend of the boot included.
  - Under TCG and `-icount` nothing backs memory on first touch, so it
    stays near the median.
  - On Firecracker and Cloud Hypervisor with KVM (`bench.yml`), it shows
    the tail of D1 and keeps it gone.
- `cell.suspend_diff_bytes` (new, deterministic) and
  `cell.suspend_diff_us` (new, timing): the second suspend of D4 on
  `agent_state` with 8 MiB, which is suspended, resumed, sent one request
  and suspended again. The size is that snapshot's heap bytes plus the
  bytes it copied (D4).
- `cell.snapshot_bytes`: now the bytes a snapshot holds, its heap bytes
  plus the frames it refers to. It stays about 8 MiB, its meaning
  unchanged ("size of that snapshot"). `heap_bytes` alone would read
  tens of KiB.

**`cargo xtask compare`.**
- Rhizo reports `suspend_diff_us` and `diff_bytes` as in D4, so the
  existing "Diff snapshot" rows get Rhizo's column.
- `snapshot_bytes` becomes the held size, as above.
- `suspend_us` keeps its 21 samples, so its 90th percentile is the tail.

**Expected movement.** These are estimates, to confirm when implemented.
- `cell.suspend_us` and `compare.*.suspend_us`: from milliseconds to
  tens of microseconds.
- `cell.resume_eager_us`: falls; nothing is copied.
- `cell.resume_touch_us`: falls; there are no faults.
- `laptop.memory_bytes`: about unchanged, since the frames replace heap
  of the same size. It and the density metrics must not get worse
  (decided by the coordinator); the implementation pull request shows
  their before and after.
- Every figure that rises is justified in the implementation pull
  request (rule 8).

## D9. The test that changes

`kernel/src/tests/snapshots.rs` asserts
`snapshot.heap_bytes() > 8 << 20`, "8 MiB of pages captured". Under D2
the 8 MiB are captured as frames the snapshot holds, not as heap bytes.
- The property tested stays: every page is captured.
- Its measure changes, to the held size (heap plus frames), which must
  still exceed 8 MiB.
- A new assertion checks that the heap part stays below 64 KiB: suspend
  copied nothing.

The spec scenarios that state these sizes change first, in this change.
The other tests on snapshot sizes are of template forks and of the
snapshot crate, which already expect references:
- `kernel/src/tests/snapshots.rs`: the 64 KiB heap of a suspended fork;
- `crates/rhizo-snapshot/src/tests.rs`: `shared_bytes`.

They hold as they are.

## D10. What this does not change

- The snapshot format, exports, loads, upgrades and delta files.
- Forks, templates, `freeze` and `template_snapshot`.
- The control protocol. `suspend` keeps returning a size, now the held
  size.
- `kernel/src/cell/{live,sched,host}.rs`. `live.rs` calls
  `restore_page` on a snapshot it owns and needs no edit for D3. If the
  implementation finds otherwise, the coordinator is told before any
  edit there.
