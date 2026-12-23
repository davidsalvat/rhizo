# Design

## D1. Which refusals

`answer` gives `EACCES` for a right the endpoint lacks, a handle without the
control right, and what the tree denies; those are recorded, in the one place
that turns an answer into a reply. `add` is left out there, as it writes its own
record with the module. Other errors are not about authority (no such label, no
budget left, a malformed frame) and a correct program meets them, so they would
bury the rest.

The kind is `tree-denied`, which the host knows already. A new kind would be a
new protocol version: a host that does not know it cannot read the record.

A promotion refused by a limit leaves two records: the one that names the limit,
on the cell that was to move, and `promote refused: EACCES`, on the one that
asked. They are different cells, a child and its parent, and both are of use.

## D2. Four by name, then the last

Folds are kept by detail as the host's signals are. A cell's fifth different
denial of a kind in a second goes to one more fold for the rest, which keeps the
latest detail and writes nothing until its second is over.

A cell can still hide a destination among more than four others in one second,
but not that it did: the record says how many. Every one was refused.
Naming all would let a port scan write a record for each port.

At most nine records a second for each kind and cell: four at once, their four
counts, and the rest.

## D3. Half of the ring is the host's

What cells cause fills at most half of the ring; beyond that it is dropped and
counted. The kind does not say who caused a record (`moved`, `ended` and
`approval-refused` come from both), so the caller does: `audit::record` for the
host's acts, `audit::caused` for what a cell can bring about, by itself or by
what it makes others do, and for every refusal.

| Record | Under the half |
|---|---|
| `egress-denied`, `auth-refused`, `publish-denied`, `scope-denied`, `tree-denied`, `narrowed` | yes, all |
| `approval-asked`, `module-requested`, `delegated` | yes, all |
| `approval-approved`, `approval-refused` | the operator's answer: no. A parent's answer, a deadline, a full channel, a cell that left: yes |
| `moved` | the host's `reparent`: no. At a parent's end, under a capped ancestor: yes |
| `ended` | by `kill`, `kill --tree`, a deadline's kill or `unload`: no. A cell that ended by itself or by its parent, or was not kept: yes |
| `created`, `policy`, `limits`, `granted`, `revoked`, `floor`, `signaled`, `expired`, `attested`, `scoped`, modules loaded and unloaded | no: only a request to the control kernel, or a deadline the host set, writes them |

A cell that a signal of the host ends is `ended` under the half; the host's
`signaled` record is not. `kill` takes every ending not collected yet, so one
that came just before it may count as the host's: one for each cell the host
knows, at a time the host chooses.

An `approval-asked` that is dropped hides nothing from the operator: `rhizo
approvals` reads the kernel's list of waiting adds, not the log, and the
operator's answer is recorded. Who follows the log only sees that records were
dropped.

A dropped record counts as one, whatever its count: `dropped` is the gap in the
records' numbers, by which the host checks that none is missing. So the counts
of a cell's records add up to its denials only while there was room.

64 folds hold twelve cells that each do their worst, or 64 that repeat one
denial. Beyond that the oldest fold leaves early, as now. So more than twelve
cells, one owner's say, can still fill the cells' half and have the denials of
other cells dropped: counted, without a name. Only the host's own records are
safe from them.

**Known limit: who holds a scoped socket counts as the host.** Its requests
(`scoped`, and the `created`, `moved` or `limits` they bring) come from the host,
so their records may fill the whole ring, though the program that holds the
socket may be one the operator trusts less. The kernel sends its records out
after each batch of requests it reads, so such a program can displace what is
recorded in the same batch as its own: counted as dropped, without a name.
 Memory: 15 KiB for the folds instead of 2, taken once at the
first denial.

## D4. Cost

Only a denial pays: a search in 64 entries instead of 8. An allowed connection
or request does no new work.
