# Design: weigh with children

## D1. One rule

Round robin gives each cell the same. That is what the weights give only while
every cell is a root of the default weight, without a CPU cap. A request for a
child therefore takes the room for its shares before the tree changes, as a
placement by the host does, and is refused without it.

## D2. The way back

To share by weight again after round robin, the scheduler learns the whole tree.
So the host does not go back when the last cell that needs weights ends. It
notes the time by the clock passed in, and goes back once nothing has needed
weights for a while since. A change that needs them clears the note. The while
is longer after a tree that took long to learn, so that learning stays a small
part of the time, however often cells come and go.

By weight, cells that would share evenly still do, so nothing is lost
meanwhile but the cost of a switch by weight.

The host looks at the note where it already looks for shares that found no
memory. No timer is set for it: a machine with nothing to run does not wake.

## D3. What stays for `tree-in-parts`

The table is still built in one part. Task 3.2c4 of `tree-in-parts` splits it.

## Alternatives

- Going back at once, and learning the tree each time: its cost grows with the
  tree, for a change of one cell.
- Never going back: every later switch would pay for weights nobody has.
