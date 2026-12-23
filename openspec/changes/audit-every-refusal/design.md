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

## D2. Four by name, then the last

Folds are kept by detail as the host's signals are. A cell's fifth different
denial of a kind in a second goes to one more fold for the rest, which keeps the
latest detail and writes nothing until its second is over.

A cell can still hide a destination among more than four others in one second,
but not that it did: the record says how many. Every one was refused.
Naming all would let a port scan write a record for each port.

At most nine records a second for each kind and cell: four at once, their four
counts, and the rest.

## D3. Many cells

64 folds hold twelve cells that each do their worst, or 64 that repeat one
denial. Beyond that the oldest fold leaves early, as now. What bounds the harm is
the ring: a denial is dropped, and counted, when the ring is half full, so the
other half is always there for what the host does. Memory: 15 KiB for the folds
instead of 2, taken once at the first denial.

## D4. Cost

Only a denial pays: a search in 64 entries instead of 8. An allowed connection
or request does no new work.
