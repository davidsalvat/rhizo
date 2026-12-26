# Device files, `utimensat` and `fchdir`

## Why

A cell has no `/dev`. `perl -e` and every shell line with `> /dev/null`
fail, or worse: a program that creates the file gets a regular one, which
keeps what is written to it in the cell's memory. `touch` fails for want of
`utimensat`, and `find` exits with 1 for want of `fchdir` (tried with the
images of `add-images`).

## What Changes

- **`/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`, `/dev/urandom`** in
  every cell, whatever its files are. `/dev` is the kernel's: a cell cannot
  replace, remove or add a name there.
- **`utimensat`**, which succeeds on a file that exists and changes nothing,
  as `chmod` does: files keep no times.
- **`fchdir`**.

### Out of scope

- `/dev/tty`, `/dev/stdin` and the like, `/dev/fd`, `/dev/shm`, `/dev/pts`.
- Shared mappings of `/dev/zero`: `ENODEV`, as for every file.
- Times of files.

## Capabilities

### Modified Capabilities

- `files`: the device files and who owns `/dev`.
- `linux-abi`: what calls on them do, `utimensat`, `fchdir`.

## Impact

`rhizo-fs` (module `dev`), `rhizo-abi` (module `devices`). No format, no
protocol and no baseline changes.
