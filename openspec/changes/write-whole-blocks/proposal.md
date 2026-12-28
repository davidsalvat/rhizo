# Write whole blocks

## Why

A write to a file copies one piece at a time, and a piece ended where a page
of the cell's memory does. From memory that is not aligned to the file's
blocks, each block went in as two pieces, the file's size moving with each.
Another cell on another CPU, reading the same live view or volume, could see
a file that ends inside a block, or a block half old and half new.

`volume_grows_under_its_cells` failed so in `ktest-smp` on 4 CPUs (#984).
The same was seen again on purpose on main at 98700f7: 344 bytes of a block,
in 1 of 3 boots as it is and in 3 of 3 with the time between the pieces made
longer.

On Linux the size moves once for each page of the file, so programs may count
on it.

## What Changes

- A piece ends where a block of the file does. The kernel looks at both pages
  of the cell that a block comes from, brings in what is missing, and copies
  from both under the same locks.
- If the second page cannot be had, the write ends short at it, as before.
- What a write asks for, takes and counts is as before.

## Impact

- Spec `files`; `write_file` in `crates/rhizo-abi/src/files.rs`,
  `copy_whole` in `crates/rhizo-cell/src/memory.rs`.
- No design of its own.
