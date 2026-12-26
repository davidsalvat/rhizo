# Count the file pages kept for a domain

## Why

The kernel keeps the pages of files that cells map, one frame each, once per
domain, up to 65,536 pages. The specs say they are charged to the domain's
root. They are charged to nobody (issue #731): a cell with a limit of 8 MiB
that keeps mappings of changing files took 134 MiB, 224 KiB of it counted, and
a neighbour without a limit was left with nothing.

`drop-old-file-blocks` gave back half of that, the old block of each file
page. This change is about the other half, the frame that is mapped.

## What Changes

- File pages are no longer kept for a domain: each cell maps copies of its own,
  which count like the rest of its memory.
- The pages of executables and libraries the host published are shared by every
  cell, as today.
- The part of the page cache that belonged to domains goes, with its bound, its
  keys and its evictions.

## Capabilities

### Modified Capabilities

- `cells`: which file pages cells share, and which the kernel drops.
- `isolation`: what a cell's mappings of files count, and the requirements on
  pages kept for a domain, which go.
- `cell-hierarchy`: what is charged, and what is shared by content.

## Impact

- `crates/rhizo-abi` (`pages.rs`, `exec.rs`), `crates/rhizo-fs`,
  `kernel/src/cell/pages.rs`: more goes than comes.
- Cells of one domain that map the same private file, not forked from each other
  after it was mapped, take a copy each. The design has the cost.
- Nothing changes for programs and libraries the host published, which is how
  the benchmarks and the images of `rhizo` start theirs.
