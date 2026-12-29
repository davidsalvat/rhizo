# Docker images as cells

## Why

To run a program today, somebody builds it into the kernel (`rhizo run`
takes the names the kernel ships) or saves a cell that already runs it.
People have their programs as Docker images. `rhizo run --image
python:3.13-slim -- python3 app.py` should be enough.

An image is a list of compressed archives and a small JSON file. A cell is
a program, its memory and its files. The host can turn the first into the
second: it builds the snapshot of a cell that has not run its first
instruction, and the kernel loads it as it loads any other. This was tried
on a kernel with two small changes: `bash` of `debian:stable-slim` and
CPython of `python:3.13-slim` ran from their own images' files.

## What Changes

- **Symbolic links in a cell's files.** Every image has them: `/bin`,
  `/lib` and `/lib64` are links in the Debian images, and the six images
  measured have 176 to 601 links each. `rhizo-fs` has none today.
- **More files in a cell**: 16,384 files, directories and links instead of
  4,096. `python:3.13-slim` has 5,632 and `node:22-slim` 7,293.
- **`rhizo run --image FILE -- command`** with an image saved to a file
  (`docker save`, or an OCI layout as an archive), then **`--image NAME`**
  from a registry, pinned by digest.
- **One place that decides about hostile layers**: the reader that merges
  them on the host, in memory. Nothing of an image is ever unpacked to the
  host's disk.
- **A command in milliseconds**: later, a cell started from the files of an
  image already loaded, so that a new command does not send it again.

### Out of scope

- Images that need more than one process: entrypoints that are shell
  scripts ending in `exec`, `bash` running commands, supervisors. They wait
  for `add-cell-processes`. The host says so when it can tell.
- Users and file modes: a cell sees user 0 and fixed modes, as today.
- Building images, pushing them, `docker compose`, `HEALTHCHECK`,
  `EXPOSE`, `VOLUME`.
- Images of another architecture than the kernel's.

## Capabilities

### New Capabilities

- `images`: from an image to a template, what is refused, what the operator
  sees, and what never reaches a cell.

### Modified Capabilities

- `control-plane`: a save with views whose path is too long says so.
- `files`: symbolic links.
- `isolation`: the bound on a cell's files.
- `linux-abi`: the calls that read and follow links.
- `snapshots`: format version 23, with links.

## Impact

- Code: `crates/rhizo-fs/src/{lib,codec,view}.rs`,
  `crates/rhizo-abi/src/files.rs`, `crates/rhizo-snapshot` (the version and
  its upgrade), a new `cli/src/image/`, and for phase 3
  `crates/rhizo-control` and `kernel/src/control.rs`.
  `kernel/src/cell/{live,sched,host}.rs` are not touched.
- New dependencies of `cli` only: a gzip decoder and a tar reader (design
  D6). `cli` also comes to depend on `rhizo-abi` and `rhizo-mm`.
- Control protocol: one version in phase 3, none in the others.
