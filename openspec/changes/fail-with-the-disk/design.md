# Design: fail-with-the-disk

## What a host says after a failed flush

Read in the source of the versions the tests use, not tried on a disk that
fails.

| | After a flush failed | Source |
|---|---|---|
| Linux, buffered files | The next `fsync` of the same open file returns 0 unless something else failed since | `Documentation/filesystems/vfs.rst`, "Handling errors during writeback" (v6.12) |
| QEMU 8.2.2, `cache=writeback`, thread pool (what `xtask` starts) | Every later flush fails too, until the file is opened again | `block/file-posix.c`, `handle_aiocb_flush`, `page_cache_inconsistent` |
| QEMU 8.2.2, `aio=io_uring` | That state is not looked at: as Linux | `block/file-posix.c`, `raw_co_flush_to_disk` |
| Firecracker 1.15.1, `Sync` engine | As Linux: each flush is one `sync_all`, and nothing is kept of one that failed | `src/vmm/src/devices/virtio/block/virtio/io/sync_io.rs`, `request.rs` |
| Cloud Hypervisor 54.0, raw file | As Linux: each flush is one `fsync` of the same file, sent through io_uring or AIO | `block/src/formats/raw/engine_uring.rs`, `engine_aio.rs`, `block/src/io/request.rs` |

Not checked: hosts other than Linux, network file systems, Firecracker's
`Async` engine and `io_uring` flushes that Cloud Hypervisor has in flight
together, beyond that nothing in the code read orders them.

So the kernel relies on none of them to repeat an error.

## D1. A failed flush is everybody's

When a flush fails, whoever sent it (a volume, the write of the table, or a
request that was abandoned since), the kernel fails:

- every attached volume that **wrote or sent** a block no commit made durable
  yet. That covers a commit with its writes answered and no flush sent, one
  whose flush is at the disk, the last commit being written again after an
  attach, and the commits that a detach, a save or the power off wait for;
- the write of the store's table under way, if it began. The table is then
  read, and written, again before it is used, as after a failure of its own.

They fail as after a request of their own that did (design D6 of
`add-volumes`): `EIO` until attached again, then as at the last commit
acknowledged. There is no second try: the blocks the host dropped still look
written.

**A volume with nothing on its way goes on**, and that is right. All it wrote
is in commits that a flush made durable, and that flush covered them: it was
sent after their writes were answered, and it succeeded with no failure
beside it (D2). Whatever the host lost since is not theirs. Changes still in
memory only are written after the failure, and the flush after them reports
their errors. A volume being attached only reads; its last commit is written
again before the next.

## D2. A flush that succeeded waits for those beside it

Two flushes can be at the disk together. The one that failed may have taken
the error of the other's blocks, and the other may be answered first. Then
the commit would be acknowledged before the failure is known. So the driver
hands over a flush that succeeded only when every flush that was in flight as
its answer was taken has been answered. Flushes started later are not waited
for, so none waits without end; reads and writes are never held.

Sending one flush at a time would do as well, but a commit would then wait
for the whole flush of another instead of the rest of it.

## Tests

The simulated disk keeps showing blocks it lost and lets the next flush
succeed. A flush of somebody else fails at every point of a commit, then the
power goes. An in-kernel test makes the driver's next flush fail while a
volume and the table are both being written, once each way.
