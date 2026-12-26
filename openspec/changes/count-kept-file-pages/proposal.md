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

- A cell whose memory is limited, by its own limit or by an ancestor's, neither
  fills nor finds the file pages its domain keeps: it maps copies of its own,
  which count like any page of its memory (D1). Public pages, those of files
  the host published, are shared as today.
- A cell that already maps kept pages when it gets a limit counts them at once
  and takes copies of its own, in parts, before it runs again (D2). It is
  the case of every child that a cell without a limit makes as its own copy.
- The program a cell starts as its child is loaded for the right domain, or for
  none when the child has a limit (D2).
- A cell without a limit keeps what it has today, but filling the cache asks
  for a frame as the cell itself would have to (D3).
- A gated instruction count of one start of a dynamically linked program whose
  pages are found, the first gated metric that goes through the page cache (D6).

## Capabilities

### Modified Capabilities

- `isolation`: who may use the file pages kept for a domain.
- `cell-hierarchy`: the sentences that said the root pays.
- `profiling`: the new count.

## Impact

- Several cells of one limited root, started apart on files private
  to it, no longer share those pages. Copies made by fork do, as before. D4 has
  the cost.
- Nothing changes for cells on files the host published, which is how every
  benchmark and the images of `rhizo` start their programs.
