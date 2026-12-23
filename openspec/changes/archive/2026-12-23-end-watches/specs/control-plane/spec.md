## ADDED Requirements

### Requirement: Watches end with their client
A watch (an `output` request, or `run` and `fork` with `watch`) SHALL
end when the client that made it is gone (a read of its connection
gives 0 bytes or an error, its write side shut down included, or a write
to it fails): the server of `rhizo up` SHALL send the kernel an
`unwatch` naming it and its cells, unscoped, and the kernel SHALL stop
sending output to it. Only the server SHALL send `unwatch`, refusing
one from a client, and the kernel SHALL refuse a scoped one.

#### Scenario: A scoped watch ends with its client
- **WHEN** a scoped client's `attach` ends after the scope's root has ended or the cell has left the subtree
- **THEN** its watch ends all the same

#### Scenario: One copy per watch
- **WHEN** the host attaches to a running cell and ends the `attach` ten times, then attaches again and the cell prints
- **THEN** the kernel sends the cell's output once

### Requirement: Output kept between watches
Output the kernel sent to a watch whose client had gone, before its
`unwatch` took effect and while no live watcher of the cell had it,
SHALL go once to the next accepted `output` request on that cell, after
its reply and before the kernel's kept output. Output written to a
client before it went is that client's. The server SHALL hold at most
1 MiB per cell and 16 MiB in all, and drop a forgotten cell's. A cell
with no watcher SHALL keep its newest 1 MiB of output for the next one.

#### Scenario: Output while nobody watches
- **WHEN** an `attach` to a cell ends, then the cell prints a line and ends, then the host attaches again
- **THEN** the second `attach` shows the line, then the cell's end

#### Scenario: Two closed watches
- **WHEN** two `attach`es to a cell end, then the cell prints a line, then the host attaches again
- **THEN** the third `attach` shows the line once

#### Scenario: A live watcher saw it
- **WHEN** one `attach` to a cell is open and another has ended, the cell prints a line, then the open one ends and the host attaches again
- **THEN** the last `attach` does not show the line

#### Scenario: Output not written to a client that went
- **WHEN** the server cannot write a line of a cell's output to an `attach` that has just ended, and no other `attach` of the cell is open
- **THEN** the next `attach` shows the line, once

#### Scenario: Output right after a detach
- **WHEN** an `attach` ends and the next command, on another connection, makes the cell print at once
- **THEN** the next `attach` shows the line, once

### Requirement: Watchers per cell
The kernel SHALL refuse, with the reason, a scoped `output` request on
a cell that has 8 watchers or more, and an unscoped one on a cell that
has 16 or more.

#### Scenario: Too many watchers
- **WHEN** a cell already has 16 watchers and another `output` request names it
- **THEN** the kernel refuses it with the reason and keeps the other watches

#### Scenario: A scoped client cannot lock the operator out
- **WHEN** a scoped client has 8 watches open on a cell and asks for a 9th
- **THEN** the kernel refuses it, and the operator's `attach` to the cell is accepted
