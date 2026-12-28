# volumes Specification

## Purpose

Defines volumes: named trees of files on a disk of the VM that outlive the
cells that use them and the VM itself, how much they hold and how they grow,
and what is left of them after a power loss or a failed disk.

## Requirements

### Requirement: Volumes outlive cells and the VM
A volume SHALL be a named tree of files on the VM's disk that keeps its
contents when every cell that used it has ended and when the VM stops and
starts again with the same store.

#### Scenario: Another cell, another boot
- **WHEN** a cell writes a file in a volume, calls `fsync` and ends, the VM is stopped and started with the same store, and another cell is granted the volume
- **THEN** the second cell reads the file's contents

### Requirement: Volume data outside the memory quota
File data in a volume SHALL NOT count against the memory limit of any
cell, and SHALL be bounded by the volume's size, not by the bound on a
cell's own files.

#### Scenario: More data than memory
- **WHEN** a cell with a 16 MiB memory limit writes 512 MiB into one file of a 1 GiB volume and reads it back
- **THEN** every byte is as written and the cell never fails for memory

### Requirement: Volume limits
A volume SHALL hold at most its size in file data, holes before a file's
last written block included, and at most its number of files and
directories; past either, a write or a new name SHALL fail with `ENOSPC`.
Both SHALL change only when the host grows the volume. `ftruncate` to more
than the volume's size SHALL fail with `EFBIG`. Overwriting data a file
holds SHALL NOT fail for lack of space.

#### Scenario: Full volume
- **WHEN** a cell fills a volume, writes one block more, and then overwrites a file and calls `fsync`
- **THEN** the extra write fails with `ENOSPC` and the overwrite is kept

### Requirement: Volume memory set aside
The kernel SHALL set aside a volume's memory (its cache, maps and names),
which only a growth changes, when it is first granted, refuse the
grant if it does not fit, and take it back once no grant on the volume is
left. All volumes together SHALL take at most a quarter of the memory
cells share. A refused grant SHALL change neither memory, nor the disk,
nor the cell, and one refused for memory SHALL say how much the volume
needs and how much is left.

#### Scenario: Memory back
- **WHEN** a volume is granted, filled, read and revoked from its only holder
- **THEN** free memory is as before the grant

#### Scenario: Too much for the machine
- **WHEN** volumes are granted one after another until the next would take them past a quarter of the memory cells share
- **THEN** that grant is refused, free memory and the store are as before it, and the volumes granted earlier work on

### Requirement: Durable commits
Once `fsync` or `fdatasync` returned 0 on a file of a volume, every
change made to that volume before the call SHALL survive the loss of the
VM, of its VMM or of power.

#### Scenario: Killed after fsync
- **WHEN** a cell writes a file, renames it and calls `fsync`, and the VMM is killed as soon as the call returns
- **THEN** the next boot finds the file under its new name with its data

### Requirement: Volumes are consistent after a power loss
After a power loss at any moment a volume SHALL be exactly as it was at
one of its commits, no older than the last one acknowledged: earlier
changes kept whole and in order, later ones absent.

#### Scenario: Power cut at every request
- **WHEN** a sequence of writes, renames, removals and `fsync`s runs on a simulated disk whose power is cut at any request, keeping any subset of the writes not yet flushed
- **THEN** the volume attaches and equals its state at a commit no older than the last acknowledged

#### Scenario: Power cut again and in the log's change
- **WHEN** the power is cut while a volume changes from one log to the other or writes a header, and cut a second time while it attaches
- **THEN** the volume attaches at the third boot in the same state as it would have after the first cut

### Requirement: Dropped commits are reported
When the last commit of a volume's log does not check, the kernel SHALL
attach the volume as at the commit before it and SHALL report the dropped
commit's number on its console, in the audit log and in
`rhizo volume ls`. When a commit that is not the last does not check, it
SHALL refuse the volume.

#### Scenario: Damaged last commit
- **WHEN** a byte of the last commit's data is changed in the store while the VM is stopped, and the volume is granted at the next boot
- **THEN** the volume is as at the commit before, and `rhizo volume ls` shows the last commit dropped with its number

#### Scenario: Damaged earlier commit
- **WHEN** a byte of an earlier commit's record is changed instead
- **THEN** the volume is refused with the reason and the store is unchanged

### Requirement: Changes commit by themselves
A change to a volume SHALL be committed at most 5 seconds after it was
made, without any call from the cell, as long as the disk keeps up, and
before `rhizo down` ends the VM.

#### Scenario: No fsync
- **WHEN** a cell writes a file without `fsync` and the VM is stopped with `rhizo down`
- **THEN** the next boot finds the file whole

### Requirement: A failed disk fails its volumes only
After a write or flush of a volume failed, or a request had no answer for
30 seconds, every call on the volume SHALL fail with `EIO` until it is
detached and attached again, which SHALL keep every acknowledged commit
and drop and report the one that failed, or the VM starts again. The
console SHALL say what the device did. No CPU SHALL wait for the disk, and cells that use no
failed volume SHALL run on.

#### Scenario: Stalled disk
- **WHEN** the disk stops answering while one cell reads a volume and another computes
- **THEN** the first cell's `read` fails with `EIO` and the second keeps its pace throughout

### Requirement: The last commit is made durable again
Before the first commit after a volume is attached, the kernel SHALL make
the last commit durable again, as a flush may have failed before the VM
started; it SHALL NOT write a volume that is only read.

#### Scenario: Flush failed before a restart
- **WHEN** a flush fails, the host still shows the blocks it dropped, the VM starts again, a cell's `fsync` succeeds and the host loses power
- **THEN** the next attach finds the volume as at that `fsync` or later

### Requirement: Volumes attach in bounded parts
The kernel SHALL attach a volume in parts, each of bounded work whatever
the volume's size, and cells and requests SHALL go on between them. All
parts together SHALL take time that grows with the volume's blocks and its
log's.

#### Scenario: A large volume with a long log
- **WHEN** a large volume with many commits in its log is attached
- **THEN** the work is at most in proportion to its blocks and its log's together

#### Scenario: A file as large as the volume
- **WHEN** a volume with a file as large as itself is attached
- **THEN** no part goes through all its blocks

### Requirement: The store
The kernel SHALL keep its volumes on one virtio block device, in regions
apart from each other, and SHALL format a store only when its first four
blocks are all zero. It SHALL refuse a device that is read-only or cannot
flush, and any store it does not recognise, leaving it unchanged. A
refusal SHALL say what is damaged, down to the slot, and that nothing was
written. A power loss while a volume is created or removed SHALL leave
the store with that volume or without it, never refused.

#### Scenario: Power cut while a volume is created
- **WHEN** the power is cut at any request of a create or a remove, keeping any sectors of the blocks not yet flushed, in a store of up to 32 volumes
- **THEN** the store lists its volumes as before the request or as after it, and each attaches

#### Scenario: A disk of something else
- **WHEN** the store is a file holding another file system
- **THEN** volume requests are refused with a message and the file is unchanged

#### Scenario: Every VMM
- **WHEN** a volume is written, flushed and read back on QEMU, Firecracker and Cloud Hypervisor on each architecture the VMM runs on
- **THEN** the data is the same on all of them

### Requirement: Growing a volume
The host SHALL be able to raise a volume's size and number of files, up to
the largest it was made for, while cells use it and without copying its data.
Its cells SHALL NOT need to open anything again. A growth that is refused, for
memory included, SHALL leave the volume, the memory and the store as they
were.

#### Scenario: Full, then grown
- **WHEN** a cell's write failed with `ENOSPC`, the host grows the volume, and the cell makes the same write again on the same descriptor
- **THEN** the write succeeds, and another cell that read the volume meanwhile saw no error

#### Scenario: A flush fails meanwhile
- **WHEN** a flush of the disk fails while a volume that cells use grows
- **THEN** the growth is answered as failed, the volume keeps its limits, and asked for again it grows

#### Scenario: Past the largest
- **WHEN** the host asks for more than the largest size the volume was made for
- **THEN** it is refused with that size and nothing changes

#### Scenario: No memory for it
- **WHEN** a growth would take all volumes past a quarter of the memory cells share
- **THEN** it is refused with what it needs and what is left, and cells go on with the volume as it was

### Requirement: Growth and power loss
After a power loss at any moment of a growth, the volume SHALL attach with its
size before it or after it, at a commit no older than the last acknowledged.
Once a growth was answered as done, the new size SHALL survive a power loss.

#### Scenario: Power cut at every request of a growth
- **WHEN** a volume grows while a cell writes and calls `fsync`, on a simulated disk whose power is cut at any request
- **THEN** it attaches with one of the two sizes and equals its state at a commit no older than the last acknowledged

### Requirement: A volume table in doubt
The kernel SHALL NOT let a cell use a volume by a table of the store that a
power loss could still undo: after a boot, and after a write of the table that
failed, it SHALL make the table it read durable first.

#### Scenario: A flush of the table failed
- **WHEN** the flush of a new table fails, the volume it speaks of is attached all the same, a cell's `fsync` there returns 0, and the power is lost
- **THEN** the volume attaches with what the cell wrote

### Requirement: Host disk taken by a volume
A volume SHALL NOT write more of the store's file than its present limits
need, whatever it may grow to.

#### Scenario: Room not used
- **WHEN** a cell overwrites the files of a volume many times over, and the volume was made for four times its size
- **THEN** the volume wrote no block past its size, its cache and the logs for that size
