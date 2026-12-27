# Design

## Context

From `add-volumes`, as built:

- Each volume has one contiguous region: two header blocks, two logs, the
  data. The table's entry says where it starts and its `Shape`: blocks its
  files may span, files, cache.
- **The shape decides both the limits and the layout.** A log is twice the
  largest tree of that shape, and the data comes after the logs. So a larger
  shape would move the second log and all the data.
- The data area is the size plus the cache, so overwriting never fails for
  space (D4 there).
- Memory is set aside at attach by the shape: 9 bytes a block, two bitmaps,
  512 bytes a file, the cache.
- The table is replaced whole and atomically: entries, flush, header, flush.

## D1. The layout is made for the largest size, the limits are apart

The entry gets a **room** beside its shape: the most blocks and files the
volume can ever have, fixed when it is made. The cache stays fixed too, as
the data area includes it.

| Decided by the room (and the cache) | Decided by the shape, which can grow |
|---|---|
| Where the logs and the data are, and the region's size | Blocks the files may span |
| | How much of the data area is used: size plus cache |
| | How much of each log is used, and read at an attach |
| | Files, and the memory set aside |

So a volume that grows **moves nothing**: it may use more of areas that are
there already.

- **What is not used costs nothing on the host.** The kernel writes no block
  past what the shape allows, so the store's file never takes more for a
  volume than its shape says: two logs, its size and its cache.
- **An attach reads the log of the shape**, not of the room, so room to grow
  does not make attaches slower.
- The room for files is the most a volume can have (32,768) unless the store
  gets a larger limit. It costs about 37 MiB of the store's addresses for the
  two logs, and saves an option. **In a small store it would be most of it**,
  so a volume gets it only if two such volumes fit in the largest hole;
  otherwise its files cannot grow past what it was made with.
- The room for blocks costs its own addresses, and 1.7% more for the logs.

Whatever compares regions uses the room: the checks of a table (overlaps, the
end of the disk) and the search for a hole at `create`. If one of them used the
shape, two volumes could overlap. A shape larger than its room is refused.

**Alternatives:**

- **Several pieces of the store for one volume**, a new one each time it
  grows. There would be no largest size to choose. Rejected: every place on
  disk would go through a list of pieces, the logs still could not grow, and
  freed pieces would fragment the store.
- **Move to a larger region**, copying. Rejected: it needs room for both,
  stops the volume while it copies, and can be cut half way. A cell can do the
  same with two volumes today.
- **One pool for all volumes, with a limit each.** Rejected in `add-volumes`
  D1: how full it is would be a channel between domains.

## D2. How much room a volume gets

`--max-size` at `create`. If it does not fit, the volume is refused. Unless
given, **four times the size, but at most a quarter of the largest hole in the
store, and never less than the size**. So no volume takes the whole store
because nobody said how large it may get. The reply and `rhizo volume ls` say
what it got. In a new store of 16 GiB:

| Size | Room |
|---|---|
| 1 GiB | just under 4 GiB, a quarter of the store |
| 4 GiB | 4 GiB, its size: a second one fits |
| 1 MiB | 4 MiB |

All of it counts in that quarter: logs, cache and the room for files (D1).

A volume at its largest cannot grow; the error says so and names that size.

**The store must be able to grow too**, or its first size would be the limit
of everything in it. `rhizo up --store-size` larger than the existing file
makes it longer, under the lock that keeps other VMs away and before the VMM
starts. A smaller size is refused, as today. The kernel reads the disk's size
at boot and needs no change.

## D3. Growing a volume that cells use

One more of the jobs on the store, of which the kernel does one at a time. So
a volume that is being attached is never grown meanwhile. In this order:

1. **Checks:** no less than now in both, within the room, not failed.
2. **Memory:** if attached, sets aside what the new shape needs more, by the
   check every attach passes (all volumes at most a quarter of the memory
   cells share), and takes from it both bitmaps in their new length. The old
   ones count beside them until step 4 is over. Refused for memory, it says
   what it needs and what is left.
3. **The table** with the new shape is written and flushed.
4. **Only then the attached volume grows**, under its lock, held once: what
   the old bitmaps say is copied into the new ones, which take their place,
   and the shape is raised. Nothing past the old limits can be on disk before
   the table on disk allows it. The old bitmaps are freed after the lock.

A refusal in steps 1 and 2, and a table that could not be written, give back
what was taken: the volume was not touched. Nothing is left to fail in step 4.
Its cells run all the time; they wait for its lock in step 4 only. From 1 to
10 GiB that copies two bitmaps of 32 KiB into two of 320 KiB, which were
allocated and cleared before. In the kernel it takes 3.3 us (D7).

**A flush that fails meanwhile**, whoever sent it, fails the growth as it fails
any write of the table (`fail-with-the-disk`): the attached volume keeps its
old limits, and if it had writes in doubt itself, it fails as well. One that
fails after step 4 leaves the new limits, whose table was durable by then. A
volume that is detached before step 4 is grown in the table alone.

**A power loss** before the header of step 3 is on disk leaves the old limits,
after it the new ones. Both are right for what the volume holds: all of it is
within the old limits, which the new ones include.

**If the write of step 3 fails**, nobody knows which of the two tables the disk
has. The growth is answered as failed and the attached volume keeps its old
limits, which either table allows. Today the next job on the store then reads
the table again. **That does not end the doubt:** after a failed flush the host
may show a table from its cache that it will never write, as with commits
(`add-volumes` D4). An attach that trusts it could acknowledge data past the
old end, and a power loss would bring the old table back.

So the next job first writes the table it read **once more where it is, with
the same bytes**: entries, flush, header, flush. If it is cut, the disk holds
the same table or the one before. Then the doubt is over, and the volume has
one of the two sizes for good. If it is the new one, growing to it again
finds the table right and only raises the limits of the attached volume.

- **Not from what the kernel holds,** which is the table from before: it
  would have to go over the slot in doubt, and a cut there could leave that
  slot's header with entries that do not match, a store that is refused.
- **After a boot too**, before the first job: a kernel that starts again on a
  host that kept running does not know that a flush failed.

It costs four requests, two of them flushes, at the first job after a boot,
and nothing at the next ones: the kernel keeps the table.

This matters without growing as well: a volume just made could vanish the same
way with what it acknowledged. So it is a task of its own, before growing
(1.0).

**The log in use gets longer in the middle of its generation.** A record may
then go past the old end. This volume never wrote there, so what is there is
zeros or a removed volume's blocks, which carry another identity: they do not
count, as behind the end of any log today. A commit begun before step 4 stays
within the old end.

A volume that is not attached needs steps 1 and 3 only. One that failed is
refused until it is attached again: its last commit is in doubt, and nothing
should be added to that.

**What cells see.** A write that had failed with `ENOSPC` works when it is made
again; nobody is woken, as no call waits for room. Suspended cells and saved
ones name a volume by its identity and commit, not by its size, so they load
as before.

## D4. Who may grow a volume, and the host's disk

**Only the host.** There is no call for it in a cell. A client of a scoped
socket is refused and the refusal is audited, as for the other volume
requests. The room was the volume's own from the start, so growing shows
nothing to other domains. The memory it takes leaves less for other volumes,
which the host alone is told, as at an attach today.

**Protocol 18** adds the request to grow, the largest size in the one to
create, and to a volume's row how far it can grow and what is used. The replies
to both requests are that row. What version 17 had keeps its bytes. `ls` says
what is used only of a volume that is attached: the table does not have it, and
reading the logs of the others for a list would cost an attach each.

**The host's disk is not promised.** The store is sparse, so its volumes may
together hold more than the host has free. When the host is full, a write of
the store fails, and the volume it belonged to fails with `EIO` until it is
attached again; what was acknowledged stays. That is so today. New: `rhizo up`,
`volume create` and `volume grow` **compare** the most all volumes may take by
their shapes with what the store's file takes already plus what its file
system has free, and warn if it is more. A warning, not a refusal: people
often mean to promise more than there is.

Alternative: take the host's blocks at once (`fallocate`). Rejected as the
default: a store of 16 GiB would take 16 GiB. It can be an option when
somebody asks for it.

## D5. The table

The entry gets the room's blocks and files, 8 bytes. 32 entries of 108 bytes
still fit one block (3,456 bytes, seven sectors, as `add-volumes` D2 says).

**This goes into version 1, before #834 lands.** Until then nobody can make a
store that lasts, so there is no older table to read. At first `create` gives
room equal to the shape, and `decode` checks that the room is no smaller,
that it ends within the store and that no two rooms overlap. A store whose
rooms are larger than its shapes is not refused by a kernel that cannot grow a
volume yet: it finds every part by the room and keeps to the shape.

Alternative: version 2 later, with a step from version 1. Rejected: more to
write and test, for stores that need not exist. The version is also shared with
the header slots of the volumes, so it would have to be split first.

## D6. Not smaller

Places are taken all over the data area, so a smaller volume would need its
files' blocks moved down, and a commit known to be under the new end before
the table says so. Nobody has asked for it. What it would give back is the
host's disk, and a store that returns freed blocks (discard) does that without
moving anything. That is the better change if the need comes.

## D7. Cost

- No gated count should move: the limits are read from the same fields, and
  the layout is computed where it is today.
- New: `volume.grow_ms`, from 1 to 10 GiB while attached, and in the same run
  the longest hold of the volume's lock (step 4). Past 100 us, the bitmaps are
  kept in pieces. Reported, not gated.
- What step 4 copies goes with the size the volume **had**, not with the one it
  gets: 64 KiB from 1 GiB, 640 KiB from 10 GiB. So a second figure is the hold
  as it grows on from 10 GiB.
- **Measured** with KVM (QEMU microvm, AMD EPYC 7763, one run): the growth
  0.66 ms; the hold 3.3 us from 1 to 10 GiB and 27.2 us from 10 to 12. Under
  100 us, so the bitmaps stay whole.

## Hostile inputs

- **A forged table:** a shape over its room, a room whose region passes the
  disk's end or overlaps another. Refused whole, as today; the fuzzer covers
  both.
- **A forged log** that names a block or a file within the room but past the
  shape: refused, as the checks use the shape.
- **A host client that grows without pause:** one job at a time, and one that
  changes nothing writes nothing.

## Checked with

The agent of `add-volumes` read this idea against the store's code (scan of a
log, commits, the repeated last commit) and found nothing that breaks. Read,
not tested.

## Decided by the coordinator

1. The room goes into version 1 now, before #834 (D5).
2. The default room (D2).
3. The control protocol version for the new request is 18.
