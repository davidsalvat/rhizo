# control-plane

## MODIFIED Requirements

### Requirement: Control over vsock
A control kernel SHALL say hello on its serial line once booted, listen on
vsock port 1024 of its socket device, and say hello again on each
connection the host makes there. From the first on, its frames SHALL take
that connection only: between two, audit records and the output of cells
SHALL wait. A connection that replaces another between two looks of the
kernel SHALL be greeted in the same way, and no byte of one connection
SHALL be read as part of another's frames.

#### Scenario: Second hello
- **WHEN** the host connects to port 1024 of a booted control kernel's socket device
- **THEN** it receives a hello on the connection, and its requests sent there are answered there

#### Scenario: A reconnect between two looks
- **WHEN** the host resets its connection in the middle of a frame and connects again, and the kernel receives the reset, the new connection and its first bytes together
- **THEN** the new connection has a new number, the old connection's partial frame is dropped, and the new connection's bytes are read only as its own

## ADDED Requirements

### Requirement: Cells cannot fill the way to the host
Over vsock, what cells cause SHALL never end the host's connection: past 2 MiB
waiting for the host, the output of cells SHALL wait with each cell, at most 2 MiB of it,
and past 2.5 MiB audit records SHALL wait in their 64 KiB. Watched cells SHALL
get equal parts of the room there is.

#### Scenario: Cells print without pause
- **WHEN** one or four watched cells print without pause for a second, over vsock, with the host's server running, slowed down or stopped for 2 seconds
- **THEN** each client gets its cell's end, and `list` is answered on the same connection

#### Scenario: A quiet cell beside loud ones
- **WHEN** another watched cell prints one line meanwhile
- **THEN** its client gets the reply to its `run`, the line and the cell's end
