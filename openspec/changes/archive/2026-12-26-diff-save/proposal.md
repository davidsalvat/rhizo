# Save a suspended cell as a diff of its last save

## Why

`incremental-suspend` made the in-kernel suspend incremental: a second
suspend after a resume copies no page (run 50753062780: 17 µs and 6 KiB
at 16 MiB, 23 µs and 8 KiB at 128 MiB). A snapshot saved to a file is
still whole. Saving the 128 MiB agent writes 128.8 MiB every time, where
Firecracker's diff snapshot of the same agent writes 1.2 MiB
(`docs/comparison.md`, "Where Rhizo loses or ties").

The format can already express a file as a delta of a base. Since
version 16, a page equal to the base's is a BASE record (kind 2), and the
base's digest ends the tree section (design D4 of `add-cell-modules`).
Two things are missing:
- the kernel cannot tell which pages a cell left unchanged since a save
  without comparing bytes it no longer has;
- a delta loads only against a module the kernel holds, not against an
  earlier save.

This is D7 of `incremental-suspend`, deferred there to a later change
with a snapshot format version reserved for it (19, after the
coordinator swapped 19 and 20 with `add-signals`).

## What Changes

- **Write tracking after a save (design D1).**
  - `rhizo save --track` marks every private page of the suspended cell
    clean once its bytes are sent.
  - Resume maps clean pages read-only with a software mark. The first
    write to one takes a fault that makes it writable in place, with no
    copy, and clears the mark.
  - The marks pass into the next suspend's snapshot, so they survive any
    number of suspends and resumes.
  - Cells never saved with `--track` keep today's mappings: no fault and
    no cost.
- **A diff save (D2).**
  - `rhizo save --since BASE FILE` asks the kernel for the pages written
    since the tracked save that wrote `BASE`.
  - The kernel writes every page still clean as a BASE record and copies
    only the others.
  - Its time and size follow the pages written, not the cell's memory.
  - The kernel stamps each tracked save with a random 64-bit export id.
    A diff names the id it is relative to.
  - The host checks that id against `BASE` before it names `BASE` by its
    digest (BLAKE2b-512) in the file. A mismatch is refused: nothing is
    written, and the host says to save whole.
- **Loading a diff (D3).**
  - `rhizo load` rebuilds a diff into a whole file on the host, against
    its base files (`--base DIR`, or the diff's own directory).
  - It follows a chain of diffs to the first whole file, then loads the
    result as today.
  - The kernel's load path is unchanged. Only module bases are resolved
    in the kernel, as now.
- **Format (D4).**
  - Snapshot format version 19, reserved by the coordinator.
  - The tree section gains the export id of a tracked save, and of the
    save a diff is relative to.
  - Page records gain the clean mark (a flag bit in a record's spare
    bytes), cleared in exported files.
  - The step from 18 to 19 adds no id and no marks.
- **Control protocol (D5).**
  - `save` gains a flags byte (track, diff) and the base's export id.
  - Its reply gains the export id.
  - Control protocol version 7 (decided by the coordinator), with the
    fields optional and trailing; `encode_as(6)` refuses them when set.
- **Metrics (D6), on both architectures:**
  - `cell.save_diff_bytes` (deterministic): the file bytes of a diff
    save of `agent_state` with 8 MiB after one request;
  - `cell.save_diff_us` (timing): that save's kernel time;
  - `cell.track_fault_insns` (icount): the cost of a first write to a
    clean page.
  - `compare.yml` gains Rhizo's "diff on disk" column beside
    Firecracker's diff snapshot.

## Not in this change

- **Dirty tracking by hardware.** x86_64 has dirty bits on every CPU,
  but AArch64's hardware updates (FEAT_HAFDBS) are optional; see D1(c).
- **Diffs of templates, and of bundles (`--tree`).** A template never
  writes after it is frozen.
- **Live migration and pre-copy rounds.** This change only saves
  suspended cells.

## Impact

- Specs:
  - `snapshots`: tracked pages, diff saves and format version 19;
  - `control-plane`: `save --track` and `--since`, and `load` of a diff.
- Code:
  - `crates/rhizo-mm`: the clean mark, in `EntryFormat`, on both
    architectures;
  - `crates/rhizo-snapshot`: the clean flag in records; capture and
    restore keep it; export writes clean pages as BASE records; the
    export id; the step from 18 to 19;
  - `kernel/src/cell/fault.rs`: the write fault on a clean page;
  - `kernel/src/cell/snapshot.rs`: marking clean after a tracked save;
  - `kernel/src/control.rs`: the new `save` fields;
  - `crates/rhizo-control`: the protocol fields;
  - `cli`: `save --track`, `save --since`, and rebuilding a diff at
    `load`;
  - `xtask`: the metrics and the comparison column.
- Hotspots:
  - snapshot format version 19, reserved for this change;
  - control protocol version 7, reserved by the coordinator;
  - `bench/baseline.json`, for the new metrics.
  - This change does not touch `kernel/src/cell/{live,sched,host}.rs`.
