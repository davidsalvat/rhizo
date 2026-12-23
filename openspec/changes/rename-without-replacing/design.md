# Design

The Linux answers below come from a C program run on Linux 6.18, with a
second tmpfs and a read-only one mounted.

## D1. One test inside `rename`

`Tables::rename` takes whether it may replace. The test goes after the
ones for views and `/run/rhizo` and before those on what is moved and
replaced, so its place gives Linux's order:

| `renameat2(…, RENAME_NOREPLACE)` | Answer |
|---|---|
| the old name is missing, or a parent is | `ENOENT` |
| an entry of `/run/rhizo` on either side | `EROFS`, as `rename` |
| across two views, or a view and the cell's own files | `EXDEV`, even if the name is taken |
| within a read-only view | `EROFS`, even if the name is taken |
| the new name is taken: by a file, a directory, a snapshot view's mount point or the old file itself; or it is `.`, `..` or `/` | `EEXIST` |
| a file, with a slash after either name | `ENOTDIR` |
| a snapshot view's mount point as the old name | `EBUSY` |
| a directory into itself | `EINVAL` |
| otherwise | moved |

The mount point of a live view gives `EXDEV` on either side, as with
`rename`: a path to it goes on inside the view. Linux says `EEXIST` or
`EBUSY` there.

`rename` of a file onto itself succeeds without the flag and is `EEXIST`
with it.

## D2. One step between cells

In a live view the whole `rename` already runs under the volume's lock.
The test runs there too, so of two cells that take the same free name one
gets it and the other `EEXIST`. On a volume on disk the move is recorded
as today's.

## D3. Memory charge

As `renameat`: room for a name is asked for first and settled after. A
move costs the difference between the names. A refused one costs nothing.
With the flag nothing is ever replaced, so no blocks are given back.

## Not taken

- **`RENAME_EXCHANGE`.** No program we ship or tried uses it. It is also
  more than a test: the two entries may be directories, so the check for
  a directory into itself goes both ways and both parents change. It can
  have its own change when a workload asks.
- **`RENAME_WHITEOUT`.** For overlay file systems, which we do not have.
- **Leaving everything as it is.** `mv` works through its fallback, so
  this is a real option: what is lost is only the step without a gap
  between cells that share a view.
