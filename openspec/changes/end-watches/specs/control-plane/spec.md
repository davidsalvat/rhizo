## ADDED Requirements

### Requirement: Watches end with their client
A watch (an `output` request, or `run` and `fork` with `watch`) SHALL
end when the client that made it closes its connection: the server of
`rhizo up` SHALL send the kernel an `unwatch` naming it, and the kernel
SHALL stop sending output to it. Only the server SHALL send `unwatch`,
refusing one from a client; in a scoped request it SHALL touch only
cells in the scope's subtree.

#### Scenario: One copy per watch
- **WHEN** the host attaches to a running cell and ends the `attach` ten times, then attaches again and the cell prints
- **THEN** the kernel sends the cell's output once

### Requirement: Output kept between watches
Output the kernel sent to a watch whose client had closed, before its
`unwatch` took effect, SHALL go to the next `output` request on that
cell, after its reply and before later output, no chunk twice. Output
written to a client before it closed is that client's. A cell with no
watcher SHALL keep its newest 1 MiB of output for the next one.

#### Scenario: Output while nobody watches
- **WHEN** an `attach` to a cell ends, then the cell prints a line and ends, then the host attaches again
- **THEN** the second `attach` shows the line, then the cell's end

#### Scenario: Output right after a detach
- **WHEN** an `attach` ends and the next command, on another connection, makes the cell print at once
- **THEN** the next `attach` shows the line, once

### Requirement: Watchers per cell
A cell SHALL have at most 16 watchers; the kernel SHALL refuse an
`output` request over that bound with the reason.

#### Scenario: Too many watchers
- **WHEN** a cell already has 16 watchers and another `output` request names it
- **THEN** the kernel refuses it with the reason and keeps the other watches
