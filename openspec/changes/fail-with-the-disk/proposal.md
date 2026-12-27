# Proposal: fail-with-the-disk

## Why

`fsync` on a volume could return 0 for data that a power loss then takes.
All volumes and the store's table are in one file of the host, so each flush
covers what everybody wrote. When the host cannot write a block, it says so
to **one** flush: on Linux an error is reported once for each open file, and
"subsequent requests on the same file descriptor should return 0". That flush
may be another volume's. The kernel failed only the volume that sent it. The
volume whose blocks were lost then flushed again, was told that all was well,
and acknowledged a commit that was not on the disk.

Found by reading the code, and shown on the simulated disk of `rhizo-fs`. Not
seen on a real host: it takes a disk that fails writes.

## What changes

- A flush that fails, whoever sent it, fails every volume with a commit on
  its way to the disk, and the write of the store's table under way.
- A flush that succeeded counts only once every flush it was in flight with
  has ended, so a failure is known before anything is acknowledged.

## Impact

- Spec: `volumes` (added by `add-volumes`, which is not archived yet: archive
  that one first).
- Code: `rhizo-virtio` (`blk.rs`), `rhizo-fs` (`store/commit.rs`, new
  `store/steps.rs`, `view.rs`), `kernel/src/cell/volumes.rs`.
- Cost: none for a volume alone. With several committing at once, a commit
  may wait for a flush of another that was at the disk with its own.
- More volumes fail when a disk does: each of them would have been in doubt.
