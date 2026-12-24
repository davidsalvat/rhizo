# Design

## D1. The description's number

`Fs::fstat` reports the index of the open file description. It is there
already, it is the cell's own, and it is encoded in snapshots with the
descriptions, so nothing is added to a socket, a fork or a snapshot.

Alternatives that lost:

- A counter per cell, never reused, as Linux does per machine: a field to
  keep, to encode and to copy at every fork, for a uniqueness over time no
  known program needs.
- The descriptor number: it differs between duplicates of one socket, which
  programs compare to know they are the same.
- A keyed hash of the kernel's number: still equal for equal places, so it
  still tells when a place is taken.
