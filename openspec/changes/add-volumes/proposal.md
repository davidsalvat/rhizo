# Volumes: storage that outlives a cell and the VM

## Why

A cell's files live in memory. They count against its memory quota, stop
at 256 MiB, and are lost with the VM unless the whole cell is saved to a
file. An agent that builds an index, keeps a cache of downloads or reads
a 5 GiB dataset has nowhere to put it. The "volumes" of today
(`crates/rhizo-fs/src/view.rs`) only share one cell's files in memory
with another cell.

## What Changes

- **A store on a virtio-blk disk.** `rhizo up --store FILE` gives the VM
  one disk, a sparse file of the host. The kernel divides it into
  volumes: named, each with its own contiguous region, size and limit on
  files (design D1, D2).
- **A driver** for virtio-blk in `crates/rhizo-virtio`, over virtio-mmio
  and virtio-pci. It never waits: a device that stops answering fails the
  volumes and stops no CPU (D3).
- **Files on disk.** A volume is the tree cells already use, with its
  names and block maps in memory and its file data on disk, reached
  through a cache of fixed size (D4, D5). Its data does not count against
  any cell's memory and is not bound by the 256 MiB limit.
- **Commits.** What a cell wrote reaches the disk in atomic commits.
  `fsync` returns once a commit holding every earlier change of the
  volume is on disk. After a power loss a volume is exactly as at one of
  its commits, the last acknowledged one or a later one (D4).
- **Granted as a live view** by the host only, at a path, read-only or
  read-write, revocable (D7). A copy of a cell (fork, template) keeps the
  view **read-only**; the original keeps writing (D8).
- **Suspend and resume** keep the volume's open files. A saved cell takes
  its volumes back only when the host binds them at load (D8). Snapshot
  in a format version of its own.
- **Host commands**: `rhizo volume create|ls|rm`,
  `rhizo grant volume`, `rhizo run --volume`, `rhizo load --bind-volume`.
  The next free control protocol version (D9).
- **Metrics** of cold and cached reads, `fsync`, sequential throughput
  and attach time. Cells without a volume pay nothing: no gated metric
  may get worse (D10).

### Out of scope

- Mapping (`mmap`) or starting files of a volume: `ENODEV`, as for every
  live view. A Python environment with compiled modules, or a binary,
  cannot run from a volume yet.
- Advisory file locks (`flock`, `fcntl(F_SETLK)`): the kernel has none
  for any file today. Asking for one fails.
- These two are the next change after this one (design, "Next after this
  change").
- Copy-on-write clones and snapshots of a volume, growing one, returning
  freed space to the host's file, checksums of data at rest, encryption
  (the host can encrypt the file), I/O rate limits per volume.
- Cells granting volumes to other cells: only the host does.

## Capabilities

### New Capabilities

- `volumes`: the store, what a volume keeps, its limits and its failures.

### Modified Capabilities

- `files`: the bound on file data is of a cell's own files.
- `linux-abi`: `fsync`, `O_SYNC` and waits on a volume's files.
- `cell-hierarchy`: a volume is reached through a grant.
- `fork`: copies read their source's volumes.
- `snapshots`: volumes in snapshots, in a format version of its own.
- `isolation`: hostile stores, hostile cells, volumes and domains.
- `control-plane`: the store and volume commands, in a protocol version of their
  own.
- `benchmarks`: volume metrics.

## Impact

- New: `crates/rhizo-virtio/src/blk.rs`, `crates/rhizo-fs/src/store/`,
  `kernel/src/disk.rs`, `kernel/src/cell/volumes.rs`,
  `kernel/src/control/volumes.rs`, `kernel/src/tests/volumes.rs`,
  `cli/src/volume.rs`.
- Changed: `rhizo-fs` (`lib.rs`, `view.rs`), `rhizo-abi` (`files.rs`),
  `rhizo-cell` (`threads.rs`, a wait), `rhizo-cap` (`grants.rs`),
  `rhizo-snapshot`, `rhizo-control`, `kernel/src/cell/{views,held,
  transfer,snapshot}.rs`, `kernel/src/control.rs`, `xtask/src/vmm.rs`,
  `cli`.
- Hotspots: the snapshot format and control protocol versions,
  each given when its code starts; `bench/baseline.json` and `docs/security.md` in the last
  phase only. `kernel/src/cell/{live,sched,host}.rs` are not touched.
- No new dependency.
