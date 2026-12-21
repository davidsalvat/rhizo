# Incremental, copy-free suspend

## Why

The comparison with Firecracker (`docs/comparison.md`, run 50716273851)
found two losses on suspend:

1. **No incremental suspend.** Each suspend copies the cell's whole
   memory into the kernel heap: 128.2 MiB for an agent with 128 MiB of
   state, even when the agent wrote one byte since its last resume.
   Firecracker's diff snapshot of the same agent holds 1.2 MiB.
2. **A long tail.** The 90th percentile of Rhizo's suspend is 18 to 20
   times the median (36.4 against 2.0 ms at 16 MiB, 303.5 against
   14.9 ms at 128 MiB).

The tail was measured before proposing a fix (design D1). Both losses
have the same root: suspend copies every page into a new heap buffer.

- With a KVM VMM, the first two suspends of each boot write into guest
  memory the host has never backed. The host faults it in, about 8 µs
  per 4 KiB page: 283 to 293 ms at 128 MiB against 7.0 to 9.3 ms for
  every other suspend.
- There are two such suspends, not one, because a lazily resumed agent
  never touches 164 KiB of its pages. Its old snapshot therefore stays
  in the heap while the next one is captured, so the heap alternates
  between two 128 MiB buffers.
- Two slow samples in seven per boot put the 90th percentile on a slow
  sample every time.

## What Changes

- **Suspend moves the cell's frames into the snapshot instead of copying
  them (design D2).**
  - The snapshot refers to every frame the cell held: those it shared,
    as today, and its private ones, which pass to the snapshot when the
    cell ends.
  - Suspend no longer copies any page, and no longer allocates any
    buffer for them. Its time follows the number of mappings, not the
    bytes.
  - The heap holds only the records and the files, sockets, handles and
    tree sections.
- **Resume moves them back (D3).**
  - A frame the snapshot alone holds goes back to the resumed cell
    mapped as it was: writable if it was writable, with no copy and no
    fault.
  - Frames shared with other holders are mapped copy-on-write, as
    today.
  - Pages held as bytes (a snapshot read from a file) are still restored
    lazily or eagerly, as today.
- **Incremental by construction (D4).** A second suspend after a resume
  stores only what the cell wrote since. Measured as the memory that
  suspend takes from free memory:
  - without a kept base: no page copied, only the records;
  - when the previous state is still held (a template the cell was
    copied from, or a snapshot still referred to): only the 4 KiB pages
    written.
  - The suspend tail goes away with the copy: no buffer, so no fresh
    memory to fault in (D1).
- **Accounting and domains (D5, D6).** Moved frames stay charged where
  the snapshot's bytes were charged until now. A resume charges them to
  the resumed cell. Moving a suspended cell to another domain keeps the
  frames its snapshot alone holds.
- **What stays.**
  - The snapshot format: kind-1 records already refer to frames, and
    `export` already writes their contents. No new version is used;
    version 20 is reserved for D7 (reassigned by the coordinator: 18
    goes to `add-cpu-profile`, 19 to signals).
  - Exported and loaded snapshots, templates, forks and the control
    protocol.
- **Metrics (D8), on both architectures.**
  - `cell.suspend_diff_bytes` (deterministic) and `cell.suspend_diff_us`;
  - the 90th percentile of `cell.suspend_us`;
  - `cell.snapshot_bytes` counts the frames a snapshot holds as well as
    its heap bytes.
  - In `cargo xtask compare`, Rhizo's `suspend_diff_us` and `diff_bytes`,
    measured the same way as Firecracker's.
- **Comparison.** Re-measured with `compare.yml`; `docs/comparison.md`
  updated.

## Capabilities

### Modified Capabilities

- `snapshots`: suspend moves the cell's frames into the snapshot, resume
  moves them back, and a second suspend stores only what was written.
- `benchmarks`: the diff and tail metrics; what `cell.snapshot_bytes`
  counts.
- `comparisons`: Rhizo's diff snapshot row.

## Impact

- Changed:
  - `crates/rhizo-snapshot/src/lib.rs`: capture that moves frames,
    `move_to`, the held size;
  - `kernel/src/cell/snapshot.rs`: suspend, restore and accounting;
  - `kernel/src/cell/frames.rs`, if the charge needs a helper;
  - `kernel/src/control.rs`: the size it reports counts held frames;
  - tests in `crates/rhizo-snapshot` and `kernel/src/tests/snapshots.rs`;
  - the metrics in `kernel/src/cell/bench/{cells,compare}.rs`,
    `xtask/src/{bench,versus}.rs` and `bench/README.md`;
  - `docs/comparison.md`.
- Hotspots:
  - `bench/baseline.json`: the new metrics, and the figures that fall,
    justified in the pull request.
  - Not `kernel/src/cell/{live,sched,host}.rs` (D3 keeps `Lazy` as it
    is). If implementation shows otherwise, the coordinator is told
    before any change there.
  - Not the snapshot format version, not the control protocol version.
- Test change: `kernel/src/tests/snapshots.rs` asserts that a suspended
  cell's 8 MiB are in the kernel heap. They are now in frames the
  snapshot holds. The assertion moves to the held size, which still must
  cover the 8 MiB (D9). The spec changes first, in this change.
- No new dependency.
