# Design

## D1. What is copied

What the cell shares with other cells of its files: its tables, the records of
files and directories, blocks, and the objects behind its descriptors. Not
public files, nor what a template holds, there or ended (`keep-template-files`):
that stays shared until the last copy lets go of it, wherever the copy is. A
block is found in a template by its file's number, its place and its address. If
the template is gone and nothing of it was kept, nothing is found and the block
is copied.

So a copy of a template copies only what it shares with its own forks, and the
parts of D2 matter for forks. Of a cell and its fork that both leave, the first
copies and the other then has the blocks alone.

Two things stay as they are. A mapping of a private file has pages of its own,
and the page cache shares public files only. A pipe a cell shares with its fork
is copied when either changes it, so each has its own bytes already, and a move
cuts nothing.

## D2. In parts

One function copies from a given place on: the next record or block, until it
is told to stop. At an end by parts (`tree-in-parts`) a part stops after 5 ms
between two of them and keeps the place. The search for the next one stops too,
after about 64 looks, as most of a large file can be a template's. Which
templates have a file is looked up once for each file. The cell stands still from the first
part to the last, and is not forked meanwhile, so what is copied stays its own.
Cells that stay behind run: what they write in between is theirs, and the cell
that leaves keeps the bytes of before.

If the cell is killed between two parts it ends as any other, and what it copied
goes with it.

An end that is applied whole copies whole, as it does pages. Only an end by
parts bounds how long the kernel is held. On GitHub's runner (Xeon 6975P-C, KVM) files
take 101 to 112 µs for each MiB on three VMMs and 172 on Firecracker, and pages 73
to 75 and 134. A block costs about 427 instructions, most of a cell's pages are
copied 2 MiB at a time, and 24 MiB of files took 4.05 ms at most.

The pages of one cell are still copied in one go. Doing that in parts, with the
place kept in the same way, is task 5.

## D3. Memory

Files come after pages, as pages can be refused. The cell's limit refuses no
copy of a file: the blocks a cell shares already count against its limit whole,
so one that is at its limit, or past it, is kept.

Its tables, and names it has from the cell it is a copy of, count only at its
first change of them. If it gets its own here they count from then on, also past
its limit: it keeps them, and gets nothing more until it is below it again. That
is at most the size of the tables, and what the cell that made these names
counted for them within its own limit. A name takes 256 bytes and its length. The
kernel's memory for each copy is asked for before it is taken. What its copies need is set aside
with its fork (D7 of `count-inherited-memory`), and is used as its writes would
use it. The part of it that is for a template's blocks stays set aside.

If the kernel has no memory for a record, the cell waits while the end of its
former parent still frees some. If it is short even then, the cell ends, and the
audit says so, as for pages.

## D4. Moves asked for

The host's placement of one cell copies whole. A move of a subtree (`reparent`,
and a cell's own request to promote a child) is checked and its memory set aside
before anything changes. Without the memory nothing moves, and who asked gets
the error. Then a walk copies in parts, and the subtree joins its new place when
all is copied. The answer comes then.

The subtree is sealed and stands still meanwhile, under the rules of the other
walks (D1 and D5 of `tree-in-parts`):

- A kill wins, whether of the subtree, of a cell of it, or of a cell above. So
  does a deadline that falls due. What was set aside goes back.
- If the destination ends, the subtree stays where it was, and who asked gets an
  error.
- A suspend, a save, a fork, another move, a child, and a handle given are
  refused as busy. A handle can be revoked.
