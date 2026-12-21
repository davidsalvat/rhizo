# Copy only the written 4 KiB of a shared 2 MiB page

## Why

The comparison with Firecracker (`docs/comparison.md`, change
`add-vm-comparison`) found Rhizo 10 to 113 times faster at starting,
resuming and copying an agent, but no better in host memory per agent:
at 100 copies, 2.3 MiB against 2.1 MiB with 16 MiB of state, and 3.5
against 3.5 MiB with 128 MiB. The agent writes one byte per request.
That byte lies in a 2 MiB page, and a copy-on-write fault copies 2 MiB
pages whole (`crates/rhizo-mm/src/cow.rs`). Firecracker's guest pays
4 KiB for the same write.

Agents per machine is the core of the thesis. A copy that answers one
request should cost a few 4 KiB pages, not 2 MiB.

## What Changes

- **Split on the first write.** A write fault on a 2 MiB page that
  another holder still maps no longer copies the page. Its large entry
  becomes a table of 512 4 KiB entries. Each entry maps its part of the
  same 2 MiB frame, copy-on-write, except the one written, which gets a
  private 4 KiB copy (design D1). A page this holder alone maps is still
  made writable in place.
- **Reference counts of a split page.** From its first split on, a
  2 MiB page is counted through each of its 4 KiB frames. Every entry
  that maps a part of it, large or small, holds one reference. The page
  goes back to the allocator whole, with its last reference (design D1,
  D2).
- **What stays the same.** Forks, templates, copies into other domains,
  parking, snapshots (capture, restore, export, the format) and teardown
  work on split pages unchanged: they see 4 KiB entries with counted
  frames (design D3). No snapshot format or control protocol change.
- **Metric.** `cell.large_write_bytes`: the memory a copy of a template
  holding 8 MiB in 2 MiB pages takes until it has written one byte of
  them. Its value falls from about 2 MiB to tens of KiB (design D6).
- **Comparison.** The comparison is measured again and
  `docs/comparison.md` updated with the new run.

## Capabilities

### Modified Capabilities

- `fork`: a write to a shared 2 MiB page copies only the 4 KiB written.
- `virtual-memory`: split pages and how their frames are counted.
- `benchmarks`: `cell.large_write_bytes`.

## Impact

- Changed: `crates/rhizo-mm/src/cow.rs` (the split, and two `Frames`
  methods with defaults that keep today's behavior),
  `crates/rhizo-cell/src/quota.rs` (`Metered` forwards them),
  `crates/rhizo-cell/src/space.rs` (an emptied table of 4 KiB entries is
  mapped with 4 KiB pages), `kernel/src/cell/frames.rs` (counts of split
  pages), `crates/rhizo-hal` (`Tlb::flush_pages`; the fake memory copies word by word, for
  the tests), `ballast first` (already on main), an in-kernel test in
  `kernel/src/tests/fork.rs`, the metric in
  `kernel/src/cell/bench/cells.rs` and `xtask/src/bench.rs`.
- Hotspots: `bench/baseline.json` (the new metric, and the rebased
  figures the change moves), justified in the pull request. Not
  `kernel/src/cell/{live,sched,host}.rs`, not the snapshot format, not
  the control protocol.
- Cost: a copy that writes every byte of a 2 MiB page takes 512 faults
  instead of one (`cell.fork_touch_*` rises; design D5). No new
  dependency.
