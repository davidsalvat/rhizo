# Proposal

## Why

Open point O9 of `add-cell-hierarchy` (design, "Room (open point O9)",
and phase 1's "What is counted") left three ways for a cell to make the
kernel take memory that no quota counts. Task 2.5 counted the room of the
channels a cell makes. These three remain:

- **Pipe buffers.** They are bounded at 64 KiB per pipe but outside the
  count.
- **File pages kept for a domain** (the domain's part of the page cache).
  A cell maps them without being charged. A full domain dropped its pages
  that no file held, even while a cell still mapped them, which made
  room for more.
- **Copy-on-write copies.** They are taken from the kernel's allocator,
  outside the writer's meter (design D1 of `add-cell-quotas`).

Measured on x86_64 `qemu-microvm`, kernel free memory before and after,
with hostile tests run against main:

| Path | Quota | Kernel memory taken |
|---|---|---|
| 510 pipes, each holding 64 KiB | 8 MiB | 32.3 MiB |
| 1024 mappings of new contents of a 64 KiB file, cache limited to 64 pages for the test | 8 MiB | 64.8 MiB |
| A fork of a cell writes the 24 MiB it shares, then takes all it can | 32 MiB | 56 MiB |

The second path has no bound but the machine's memory. The cache drops
pages that are still mapped, so it never fills, and the frames those
mappings hold are counted by nobody. The 1024 mappings are only the
test's own stopping point. The third is bounded: a fork rewrites at most
what its parent holds, which the parent's quota bounds.

## What Changes

- **Pipes count.** Each pipe counts its capacity (64 KiB) against the
  cell's memory, from `pipe2` to the close of its last end. A pipe past
  the limit is refused with `ENOMEM`.
- **Mapped cache pages stay counted in their domain's limit.** A page
  stays kept while a cell maps it, so the frames a domain's cells map from
  the cache, which no quota counts, never exceed the domain's limit of
  kept pages. A page with no room is the cell's own copy, counted in its
  quota. A frame the cache filled never credits a cell that gives it back.
- **Copy-on-write copies stay as they are**, and design D1 records why:
  charging them to the writer without an owner per frame either lets a
  fork's count drift below what it holds or charges a parent twice for
  memory it shares, and the second killed cells of the in-kernel tests
  that fork near their limit.

No snapshot, control-protocol or benchmark-baseline change. The counts are
recomputed from what a snapshot or a fork already holds.

## Impact

- Specs: `isolation` (two requirements added).
- Code:
  - `kernel/src/cell/{frames,image}.rs`
  - `crates/rhizo-abi/src/{lib,poll,pages}.rs`
  - `crates/rhizo-fs/src/{lib,io,codec}.rs`
  - the `hog` cell
  - in-kernel tests in `kernel/src/tests/quotas.rs`
- **Behavior.** A cell with a memory limit now runs out of it sooner if it
  holds many pipes (64 KiB each), and `pipe2` can fail with `ENOMEM`.
