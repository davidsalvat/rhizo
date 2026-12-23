# Design

## D1. A copy each, made when it is used

When an owner loses its grant (`Fs::keep_own`), its mount gets a volume of its
own on the same tables, which stay shared until one of the copies is used.
That one then copies them; a cell's own tables wait the same way after a fork.
File blocks stay shared by reference count, and are copied one by one as they
change. The tables of a view that was never copied stay in place (`Tree`), so a
read or write through a view counts no references: with the tables in an `Fs`,
reading 1 MiB through a view cost 3.5 % more instructions.

- **Later copies.** The mount is marked as the cell's alone, and a copy of the
  cell's tables gives such a mount another volume. So forks and template
  copies made later need no step in the kernel. If the directory is shared
  again, it is a view again and its forks share it.
- **No failure that leaves it shared.** The revocation allocates a few small
  records per owner and copies no tables of the volume, so there is no step
  that a memory limit could refuse. The empty directory with `EIO`, which a
  failed copy would call for, does not occur.
- **Memory.** The copies share their blocks and tables until used. The
  first use of a copy copies the tables, and what a cell then writes counts
  against its own memory.
- **What was open goes on** in the copy: the same offsets, files already
  removed, and the working directory. A copy also keeps files that were
  removed but that another owner had open at that moment; they counted
  against it before too.

Alternative: an empty directory and `EIO`, as receivers get. Rejected: the
files were the source's own, and a fork must not lose them.

Alternative: copy the tables of the volume for each fork at the revocation.
Rejected: it costs the number of forks times the number of files, in one turn
of the control loop.

## D2. What the revocation costs

One turn of the control loop visits each owner once. The size of the
directory does not multiply that:

- **The volume's tables** are copied at most once, when the descriptors open
  on the ended view are closed: together, after the last owner took its copy.
- **The tables of forks that changed nothing yet** are still shared, and hold
  a slot for each file that moved into the volume. Forks that share them get
  the same changed tables, so they are copied once, not once per fork.
- **A fork that did change something** has its own tables, and nothing is
  copied.

Counted on x86_64 (`-icount`), with 10 files, instructions of one revocation:

| Forks | Waking at different times | At the same time | Runnable |
|---|---|---|---|
| 100 | 57,925 | 60,025 | 61,472 |
| 400 | 223,113 | 235,765 | 236,078 |
| 1,600 | 911,236 | 974,836 | 955,369 |

So about 600 per fork, of which 160 in the grant table. Revoking a receiver
that has forks costs about 1,550 per fork, as before this change. Until the
scheduler found a cell without walking the others (#484), the last two columns
grew with the square: 11.0 and 9.7 million at 1,600 forks.

With 1,000 files and 100 forks (`cell.view_end_insns`), giving the forks the
same changed tables takes 97,884 instructions, and a copy for each 1,200,282.

At the most cells a kernel can hold (65,536) one revocation would be about
40 million instructions: some 16 ms at 2.5 GHz and one instruction per cycle.
That is extrapolated, not measured, and leaves out cache misses. If it is ever
too long, the volume can carry an "ended" mark, set once under its lock, and
each owner take its copy at its next access. Not built: it adds a check to
every access through a view.

`CELLS_MAX` must not rise to 261,120 before this is looked at again.

No cell can start such a revocation: a cell's `revoke` names an endpoint or a
cell handle, never the grant of a view, and the exit of an owner leaves the
grants of its forks. Only the host revokes one, and it made the forks.

## D3. Who else holds the files

- **A suspended fork** has the files as they were when it was suspended,
  since its snapshot holds them. Resumed without a grant, they are its own.
  What it had open there fails with `EIO`, as after any suspend of an owner.
- **A template** gets its copy as a live fork does, and its copies get theirs
  from it.
- **A single fork whose own grant is revoked** gets its copy, and the view
  goes on for the others.
- **Volumes on disk** are left alone: no cell owns one, and their lock makes
  no copy. A cell whose grant on one ends loses it, as before.
