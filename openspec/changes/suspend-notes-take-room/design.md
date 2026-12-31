# Design

## D1. The room is known before the note is made

The note has a bit for each block, and the file tables know how many blocks
they hold. A suspend adds the note's bytes to what it sets aside before it
changes anything, and the note is allocated once, at that size. A volume that
other cells write to meanwhile may grow past what was asked for: blocks past
it are not noted, and count for the cell once it is resumed.

## D2. The suspended cell counts it

The note counts beside the cell's other kernel memory, once what the suspend
held is let go of. It is there already, so the limit refuses none of it: a
cell at its limit reads up to 3 frames past it while it is suspended (8 KiB
for 256 MiB of files, and the note's record). A new limit for the suspended
cell must cover what it counts, the note included, as for the rest.

The resumed cell does not count it. The note is freed once its bits are read,
after the files are decoded, so until then the limit has that much less set
aside. The resume takes as much more of the kernel's reserve, which the count
of the note had left alone: together they leave what they did without it.
