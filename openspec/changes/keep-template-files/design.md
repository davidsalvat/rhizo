# Design

## D1. When the files go

The kernel keeps the list of the template's regular files when it ends, and
nothing else of it: no descriptors, sockets or directories. It has to learn
that no copy shares them any more, and a look at every block at every cell's
end would take too long: an image of Python has 28,000.

What nobody shares any more is not shared again, since nothing copies the list.
So a look starts at the last file, lets go of what nobody shares, and stops at
the first block somebody does. The next look goes on there. All the looks at
one template together take one step for each block, and one look usually takes
a single step.

What the copies wrote over stays too until the look gets there: at most until
the last copy ends.

**Rejected:** a count of copies in each cell's files. Every fork would pay for
it, and copies made before the template was published would not be in it.

## D2. What it does not reach

A withdrawn template is held like one that is published. A cell cannot write a
file-only module's files, so nothing changes for them.
