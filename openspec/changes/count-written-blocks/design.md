# Design

## D1. A block names who counts it

A block of file data is `Arc<Content>`: the box with its page and the number
of an account. A cell's file tables have an account of their own; the cell
counts the blocks that bear it. The tables keep how many of their blocks bear
another (`apart`), so what the cell counts is known without a walk, and the
difference between two moments is what a call counts, as before. A truncation
that clears the end of a block is a write to it.

A write to a block of another account makes it the writer's: a copy if others
hold it, in place if nobody does. It is asked for as a new block is, whether
or not it is copied. So nobody can fill a block that counts for nobody again
and again: the first write counts it.

Each file notes the account all its blocks bear, or that they differ, so that
who takes or drops a whole file looks at its blocks one by one only then.

Holes of a file's block list have no block to bear a number. The tables keep
how many the cell got without counting them (`gaps`); of the holes that go,
those it counts go first, and one it fills counts its slot if no other is
left that does.

The number takes 8 bytes in a record that has them to spare in the kernel
heap's smallest piece. The compiler checks its size.

## D2. When a number ends

Numbers have 64 bits, start at 1 and are never given twice. 0 is a block
nobody counts.

| When | What the blocks bear afterwards |
|---|---|
| A copy of a cell changes something first, and gets tables of its own | the tables get a new number, so none of the blocks is counted yet |
| The same, of a cell whose limit covers what it inherits | the tables keep the source's number: the pot of D7 of `count-inherited-memory` goes with those blocks |
| A source ends before its copies | the blocks keep its number, which nobody has; a copy that writes one takes it over in place |
| A cell leaves its domain | it keeps its number. What it copies for the move becomes its own; what a template holds stays as it is |
| A cell is resumed | new tables, a new number; blocks it had not counted bear 0 |
| A snapshot is loaded from its bytes, or a bundle | a new number for all of them: they are all its own |
| A copy of a template is made from the template's snapshot | a new number, and none of the blocks bears it |
| The host gives files to a cell it starts | none is counted until the cell writes it |

A crew has one set of files, so one number, whichever of its processes writes.

## D3. A write refused half way

A write goes block by block. Each is asked for, then written and counted; at
the first that is refused the call returns what it wrote, or `ENOSPC` if that
is nothing. If the memory the bytes come from faults, the block it had begun
is the cell's by then and stays counted.

## D4. Live views

Cells that share a directory see one tree, whose data its owner pays, up to
the room the owner set aside for it when it shared it. A write to a block the
tree does not count takes from that room as a new block does, and is refused
when it is used up. Nothing is counted when the directory is shared, so a cell
that may share one today still may. The blocks of a snapshot of a directory
count for who wrote them.

## D5. Suspended cells

The bytes of a snapshot do not say what the cell did not count, and need not:
who loads them has all of it alone. The host keeps a bit for each block beside
the snapshot of a cell it suspended, in the order of the encoding, none if the
cell counted all, and gives them to the cell's new tables.

## D6. What was considered

- **A count of a copy's inherited blocks**, without a mark in each: it cannot
  tell which of two blocks a write or a removal is about.
- **To count all blocks a copy gets**, as it gets its limit: it would refuse
  limits to copies that only read, and a fork would walk its files.
- **A bit instead of a number**: a block two copies share would be counted
  for either, or neither.
