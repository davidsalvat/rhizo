# Give the forks of a view's owner their own files when the view ends

## Why

A live view shares a directory between its owner and its receivers, under
grants. A fork of the owner shares it too, under a grant derived from the
owner's. When the owner's grant is revoked the view ends and the receivers
lose it, but the owner keeps the directory, since the files are its own. Its
forks, made before or after, went on sharing it with the owner and with each
other, with no grant that could be revoked.

## What Changes

- An owner that loses its grant while it lives keeps the files as they were,
  in a copy of its own. Each of its forks does the same.
- A fork made after that gets the files copy-on-write, as it gets the others.

## Impact

- Specs: `files` (a new requirement).
- Code: `crates/rhizo-fs/src/view.rs`, `kernel/src/cell/views.rs`; a new
  metric, `cell.view_end_us`.
- No operator can grant or revoke a live view yet: only in-kernel tests and
  benchmarks do. This comes before the control protocol offers volumes.
