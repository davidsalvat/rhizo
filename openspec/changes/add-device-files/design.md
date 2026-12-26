# Design

## D1. In no table

`/dev` and its files are constants of the kernel. Their inode numbers are
past what a cell's table can hold, and one is looked at only where the
table has none, so:

- a cell starts, forks and is suspended at the same cost, and is charged
  nothing;
- a lookup that finds a name in the cell's own directories pays nothing. One
  that does not, in `/` only, compares it with `dev`.

Alternatives: real entries in each cell's tree (six more records at every
start, a format version, and rules to keep the cell from changing them), or
files the host puts there (what is written to them stays).

A volume, a live view and a snapshot view have none: only the cell's own
root does. So a cell learns nothing from a view, and a volume's `dev` is an
ordinary directory.

## D2. The kernel's names

In `/dev`, creating, removing, renaming and binding a socket fail with
`EROFS`, as in `/run/rhizo`. `/dev` itself cannot be removed or renamed
(`EBUSY`), nor be a mount point. The host cannot give a cell files there: an
image's `/dev` is to be left out by whoever unpacks it (`add-images`).

## D3. Snapshots: no new version

A descriptor or a working directory in `/dev` is saved as any other, with its
inode number, which decoding checks. A file with one is refused by a kernel
from before this change ("corrupt"); every other file is as before.

A cell saved with a `/dev` of its own keeps it, and has no device files.
Taking it away would lose the cell's data.

## D4. Reads are cut

`/dev/zero`, `/dev/full` and the random devices fill any length. `read` and
`pread64` go in pieces of 16 KiB with the look of `bound-long-calls` between
two, by the code of `getrandom`: the count stays whole, signals wait, and a
copy or a loaded cell makes the call from its start, so its random bytes are
its own. `dd bs=1M` therefore writes whole blocks. A `readv` ends short
instead once the CPU is wanted, as Linux allows.

A descriptor closed or replaced by another thread between two pieces ends
the call with the bytes it gave (D6 there).

The random bytes are `getrandom`'s. `/dev/random` never blocks.

## D5. `mmap`

A private mapping of `/dev/zero` is anonymous memory, by the same code.
Others are `ENODEV`.
