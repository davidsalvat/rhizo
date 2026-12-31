# Design: count-ends

## D1. The parent pays
The parent made the cell, or took it in, and gets back what it had. It pays as an
asker does (`count-answers`, D1 and D2): no slice, to its domain and the caps
above it. A root's end has no parent to pay it (D2).

- **Freeing.** The CPU that ran the cell last frees its memory, outside the
  scheduler's lock, once its last slice was charged. It hands in how
  long that took beside the cell's record, which moves in eight registers and has
  no room left.
- **The tree.** The boot CPU applies the end inside `Host::costing` of the
  parent, one end at a time, and charges the time to free with it: one charge.
- **Its CPU-time limit.** Both count there as a request's work does.

## D2. Who asked pays once
An end inside other work for a cell, such as a signal it sent, is left out of that
work's charge, as all nested work is: the parent pays the end, the asker the rest.
So the end that a `SIGKILL` brings is no longer the sender's, as D1 of
`count-signals` had it, unless the sender is the parent. A root has no parent: its
end stays in the work of the cell that asked for it.

## D3. Subtrees and parts
What ends with a top is the work of the top's parent, whatever the depth: the
cells between end too. An end that goes by parts (`tree-in-parts`) charges each
part so. A cell that a walk promotes is moved for the same end, and counts in it.
A part that goes over cells promoted by two ends counts for the first one's payer.

## D4. Cost
Two readings of the clock to free the cell, two to settle its end and one charge for
each end; for each part, two and one charge.
On round robin, with no CPU-time limit, the CPU that frees the cell reads no clock.
The time goes from there to the record in a slot of that CPU: a switch carries
nothing of it. Counts against main (5b6713f), the first as GitHub reads main and
sample by sample, as its one figure may hide a part:

| | before | after |
|---|---|---|
| `cell.child_spawn_insns` | 70,731 | 71,071 |
| `cell.tcp_resume_insns` | 45,481 | 45,530 |
| `cell.crowded_end_insns` | 19,934 | 20,023 |
| `cell.crowded_kill_insns` | 12,941 | 13,030 |
| `cell.switch_insns` | 827 | 826 |

The first two are over their gates.

On real machines (run 52981615457: 100 pairs of boots, four runners, four VMMs).
The measure, set before the run: the mean logarithm of the ratio for a child's
spawn and end, level if its 95 % range contains 0 or it is under 1 %. It is
+0.78 % (-0.10 to +1.62): level. The two beside it are dearer: a crowded kill
+1.95 % (+1.31 to +2.64), a crowded end +1.34 % (+0.64 to +2.06).
