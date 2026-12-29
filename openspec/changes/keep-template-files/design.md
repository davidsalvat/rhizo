# Design

## D1. When the files go

When the template ends, the kernel keeps a list of those of its regular files
that copies share, and nothing else of it: no descriptors, sockets or
directories. A block that no copy shares goes at once. Then the kernel has to
learn that no copy shares the rest any more, and a look at every block at every
cell's end would take too long: an image of Python has 28,000.

What nobody shares any more is not shared again, since nothing copies the list.
So a look starts at the last file, lets go of what nobody shares, and stops at
the first block somebody does. The next look goes on there. All the looks at
one template together take one step for each block, and one look usually takes
a single step.

What all copies wrote over since stays too until the look gets there: at most
until the last copy ends.

**Rejected:** a count of copies in each cell's files. Every fork would pay for
it, and copies made before the template was published would not be in it.

## D2. Which templates

One that was published, withdrawn since or not, and one with a copy in another
domain: made there because a cell asked for it, or gone there since, placed or
moved by the host or a cell, or promoted at its parent's end. Of any other
template the last copy writes in place, as before.

When cells leave a domain the kernel marks every template there, as it does not
know which one they are copies of. The tree of cells says which domain a change
made cells leave, and the kernel asks it after every change, before what ends
with that change goes: a template that ends with the same parent is marked too.

A cell cannot write a file-only module's files, so nothing changes for them.

## D3. What is set aside

A template with a memory limit counts its files, and what its copies need to
write to them is set aside once for all of them (D7 of
`count-inherited-memory`). At its end that falls by the blocks others hold. The
list is no such other: they are counted before it is made.
