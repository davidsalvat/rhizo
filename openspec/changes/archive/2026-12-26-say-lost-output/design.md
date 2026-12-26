# Design

## D1: The count

A cell's capture is now its bytes and a count of those it printed that were not
kept: past 1 MiB, or for lack of the kernel's memory. Taking the output takes
both. `isolation` had the cell's call succeed all the same, and that stays.

The count says how many are missing, not where. Past 1 MiB nothing more fits
until the output is taken, so they are missing at its end. When memory was
short a later small write may still fit, and then some of what is missing came
before it. A place for each hole would need a list that the cell makes grow.

## D2: The line

```
[rhizo: 65536 bytes of output lost, as the kernel had no room for them]
```

It goes to the watchers after the output it was taken with. The control
kernel's own bounds lose output too, and use the same line:

- a cell with no watcher keeps its newest 1 MiB between suspensions: the line
  comes before them;
- an ended cell whose output is dropped to make room for others
  (`bound-waiting-loads`), and one forgotten by `kill` before its watchers had
  all: the line comes before the cell's end.

The count may be short in one case: a cell suspended several times with nobody
watching. A line already in its output can then be cut with the rest, and the
bytes it told of are not counted again.

The line takes no memory in the capture: the kernel makes it when it sends it.

**Nothing may rely on it.** It is text among the cell's text, and a cell can
print the same words. A frame of its own would tell them apart, but needs a new
version of the protocol, and what it would serve is a person reading. The
server's line for slow clients works the same way.

## Cost

A write that fits adds zero to a count. The benchmarks that print are few; the
system call counts show it.
