# Advisory file locks

## Why

Every request for a file lock fails today, on purpose: a lock granted falsely
corrupts what it protects. So SQLite cannot open a database in a file (`disk
I/O error`, tried in `add-images`), and two cells that write one volume have
no way to take turns but files made with `O_EXCL`, which stay when their maker
ends.

## What Changes

- **`flock`**, and **`fcntl`** with `F_GETLK`, `F_SETLK`, `F_SETLKW` and the
  same of `F_OFD_*`, on regular files and directories.
- First on a cell's own files, then between the cells that write one shared
  volume. A cell that waits wakes when the lock is free.
- **A lock on a shared file never outlives the cell that took it running.** A
  copy, and a cell suspended while it held one, gets `EIO` on the
  descriptors that held it, so no program goes on as if it still had the lock.

### Out of scope

- Locks through a **read-only** view: refused, as today (design D4).
- `F_SETLEASE`, `F_NOTIFY`, mandatory locks, and telling a deadlock
  (`EDEADLK`): two cells that wait for each other wait until a signal or
  their end.
- SQLite's WAL mode, which needs shared mappings of files.
- A new snapshot version (design D5 says what is lost).

## Capabilities

### Modified Capabilities

- `linux-abi`: the calls.
- `files`: who holds a lock, between cells too, and its bounds.
- `snapshots`: what a suspend and a copy make of locks.

## Impact

`rhizo-fs` (a new module `locks`), `rhizo-abi`, and the kernel's wake-up of
cells. No format, protocol or baseline changes. `docs/security.md` gets a
paragraph on D3 and D4.
