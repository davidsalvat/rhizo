# Design

## D1. A mark in the encoding, the blocks beside it

In the files section a block is a byte `1` and its 4 KiB. In a snapshot the
kernel holds it may also be a byte `2` and nothing else: its data is the next
of `Snapshot::blocks`, a list of references in the order of the section.

Everything else of the section stays encoded. The other way is to keep the
whole `Fs` beside the snapshot. It would save the walk of the tables too, but
descriptors, sockets, views and locks are renumbered or dropped on the way
through the encoding, and each of those steps would need a second form.

The mark never leaves the kernel, and `Fs::decode` refuses it in bytes from
outside, like any unknown one.

## D2. Which snapshots keep blocks

| Snapshot | File data |
|---|---|
| a suspend's | referred to |
| one taken of a cell that runs on (a save) | bytes, as today: it would make the cell copy each block it writes, past what its limit covers |
| a volume the cell owns | bytes, as today: others may write it |
| one read from bytes | bytes |

## D3. Who counts them

The suspended cell counts what the cell counted, and stays one of the holders
of what it shares with its copies (the pot of D7 of `count-inherited-memory`):
nothing is handed over at the suspend or taken back at the resume.

Each block names the account that counts it (`count-written-blocks`). The
resumed cell takes its old account's number, so the list of uncounted blocks
is not needed. The count of holes that are not its own, 8 bytes, stays in the
suspended cell's record.

Used for a cell that is not the one suspended (a copy made from the
snapshot), the blocks are what a fork's are: shared, and counted by the rule
for that copy.

## D4. Room

| Step | Asks for |
|---|---|
| suspend | the section without the data, and 16 bytes a block for the list |
| resume | the tables decoded, without the data |
| move to another domain | the data, before anything changes |
| export in one piece | the data, as today |
| export in steps | the marks' places; the data goes out of the blocks |

A move writes the data into the snapshot: a domain shares no block with
another. It is refused as today without room for it.

## D5. Export in steps

`Outgoing` reads the files section as slices of the snapshot's bytes. It then
goes from mark to mark: the bytes between two marks, a `1`, the block. The
section's length in the file is its own and 4,096 bytes for each block. The
checksum is taken over the same bytes, so the file is the one an export
writes today, byte for byte: the test of this change compares the two.

## D6. What it costs a cell without files

One comparison at a suspend and one at a resume: cells whose files never
changed skip the section already (`plain_files`). `cell.suspend_insns` and
`cell.resume_insns` must stay within their gates. A new metric,
`cell.files_cycle_insns`, is a suspend and a resume of a cell with 1 MiB of
files; its first figure is taken on main before the change (rule 7).
