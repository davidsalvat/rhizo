# Proposal

## Why

Cells and domains take their identifiers from one 32-bit counter that wraps.
The kernel takes for granted that none is used twice: they key the claim of
a host operation, the owner of the FP registers, grants, sockets, the
ownership tree and, for a domain, the file pages it shares. After 2^32 of
them a new cell could get the identifier of a live one, or 0, which means
"none". A cell with the right to spawn gets there
alone in about 10 hours, at the 8.1 us that a child made and ended takes
(`cell.child_spawn_us`). What each table would then do was
not followed; this change makes it impossible instead.

## What Changes

- Past the last identifier the kernel makes no cell: spawning, forking,
  loading and resuming fail as they do without memory. Cells that run are
  not disturbed.
- The last 65,536 are kept for the new domains of cells promoted when their
  parent ends, which cannot be refused. Cells are not moved in the tree
  once only those are left.

A suspended cell cannot resume in that kernel either. It stays suspended,
and its snapshot can be loaded in a new one. So a cell that makes children
without pause can still stop its VM from making more, until it restarts:
this change turns a possible mix-up between cells into a refusal, and does
not limit the rate.

## Out of scope

Identifiers of 64 bits, since they are the key of every table; and a limit
on how fast a cell makes children.

## Capabilities

### Modified Capabilities

- `cells`: identifiers are never used twice.

## Impact

`kernel/src/cell.rs` and the six places that took an identifier. A few
instructions for each cell made. No format or protocol changes: the errors
are those of memory running out.
