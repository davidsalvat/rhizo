# files Specification

## Purpose
Defines the file system each cell has: in memory, private to the cell,
carried by its snapshots and shared copy-on-write with its forks.

## Requirements

### Requirement: Files in a cell
Each cell SHALL have its own tree of directories and regular files, created,
read, written, listed, renamed and removed through Linux system calls with
Linux semantics.

#### Scenario: Same behavior as Linux
- **WHEN** a C program that creates, writes, reads, lists, renames and removes files runs as a cell and in an empty directory on Linux
- **THEN** both print the same output and exit with the same status

#### Scenario: Unlinked while open
- **WHEN** a cell unlinks a file it has open and then reads it through the descriptor
- **THEN** it reads the file's data, and the data is freed when the descriptor is closed

### Requirement: Files are private
A cell SHALL NOT see or change another cell's files, except through a view
granted to it. Renaming, creating or removing a file SHALL change only the
caller's own tree and the views it shares.

#### Scenario: Two cells, same path
- **WHEN** two cells write different contents to the same path
- **THEN** each reads its own contents

#### Scenario: Renames do not signal
- **WHEN** a cell renames, creates and removes files in a loop while another cell with no view of its files lists and stats the same paths in its own tree
- **THEN** the second cell's listings never change

### Requirement: Bounded file data
A cell SHALL hold at most 256 MiB of file data of its own; a write past
that bound SHALL fail with `ENOSPC`, and a file of its own SHALL NOT grow
past 256 MiB (`EFBIG`). Files in a volume granted to it are bounded by
the volume instead.

#### Scenario: Out of file space
- **WHEN** a cell holding 256 MiB of file data writes a new block
- **THEN** the write fails with `ENOSPC` and the kernel keeps running

#### Scenario: A runtime larger than 64 MiB
- **WHEN** a cell is given a 121 MiB executable among its files
- **THEN** it holds the whole file and can start it

#### Scenario: A large file in a volume
- **WHEN** a cell granted a 1 GiB volume writes a 300 MiB file in it
- **THEN** the writes succeed and the bound on the cell's own files is unchanged

### Requirement: Initial files
The kernel SHALL let the host give a cell files when it spawns it.

#### Scenario: Input file
- **WHEN** a cell is spawned with a file and reads it
- **THEN** it reads the given contents

### Requirement: File data takes its own size in memory
A cell's file data SHALL take at most its size in kernel memory plus a small
bookkeeping overhead (under 1/16), so the 256 MiB bound on file data is also
a bound on the memory it uses.

#### Scenario: A 16 MiB file
- **WHEN** a cell writes a 16 MiB file and holds it
- **THEN** free memory drops by less than 17 MiB, cell memory included

### Requirement: Snapshot views
A read-only snapshot view SHALL give the receiver, mounted at the path the
grant names, a copy-on-write copy of a directory subtree as it was at the
grant, sharing file blocks without copying them; later changes on either
side SHALL NOT reach the other.

#### Scenario: Dataset handed over
- **WHEN** a cell grants a snapshot view of a 16 MiB directory and then changes a file in it
- **THEN** the receiver reads the old contents, writes fail with `EROFS`, and free memory dropped by less than 1 MiB

### Requirement: Live views
A live view SHALL share a directory subtree between its owner and the
receiver, read-only or read-write as granted: each SHALL see the other's
changes at once, and data written through it SHALL be charged to the
owner's memory limit.

#### Scenario: Shared work directory
- **WHEN** a parent grants a child a read-write live view and the child writes a file there
- **THEN** the parent reads it at once, and a read-only receiver of the same view reads it and cannot write

### Requirement: Views do not escape
A view SHALL reach only its subtree: `..` at its root SHALL stay there,
and `rename` or `link` across its boundary SHALL fail with `EXDEV`. A
revoked view SHALL read as an empty directory and descriptors opened
through it SHALL fail with `EIO`.

#### Scenario: Climbing out
- **WHEN** a receiver opens `../../secret` from the root of a view and renames a file of the view into its own tree
- **THEN** the open finds nothing outside the view and the rename fails with `EXDEV`

### Requirement: Live view numbers are never used twice
The kernel SHALL NOT give a live view a number that another one had since
the kernel started. When none is left it SHALL refuse to share a directory
or grant a volume that has none, as when memory runs out, leaving the
directory its owner's and the other views as they were.

#### Scenario: No number left
- **WHEN** the last number was given to a view, and the host shares another cell's directory
- **THEN** it is refused, the directory reads as before, and a cell granted the first view reads that view's files

#### Scenario: No number left for a volume
- **WHEN** no number is left, and the host grants a volume that no cell holds
- **THEN** it is refused and the volume detached, and its files are as they were when it is granted later

### Requirement: An owner without its grant shares nothing
When the grant of a live view's owner, or of a copy of its owner, is revoked
while the cell lives, the cell SHALL keep the directory as it was then, as
files of its own: it SHALL see no later change of another cell there, and no
other cell its changes. What it had open there SHALL go on. The same SHALL
hold for templates, and for copies made afterwards. A cell suspended at that
time SHALL have the files as they were when it was suspended.

#### Scenario: Forks of an owner
- **WHEN** a cell that owns a live view is forked, its grant is revoked, it is forked again, and then all three write in the directory
- **THEN** each has the files as they were at the revocation and its own changes only, and the receivers' directories are empty

#### Scenario: One fork's grant
- **WHEN** the derived grant of one fork of the owner is revoked
- **THEN** that fork has its own files from then on, and the owner, its other forks and the receivers go on sharing the view
