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

### Requirement: The server connects again
When its vsock connection to the kernel ends and the VM runs on, the server of
`rhizo up` SHALL connect again with the kernel's secret, and answer each
request in flight, a watch too, with an error. It SHALL never send a request
again by itself. The audit log SHALL then say after which record some may be
lost, and between which two some are.

#### Scenario: A cell prints and the server reads nothing
- **WHEN** a client watches a cell that prints without pause and the server stands still until the kernel ends the connection, then goes on
- **THEN** the client gets an error or the cell's end, `rhizo ps` answers, and the audit log has a `reconnected` record

#### Scenario: A request while there is no connection
- **WHEN** a client asks for something before the server is connected again
- **THEN** it gets an error at once that says nothing was done, and the same request on the same client connection is answered later

#### Scenario: Records lost with the connection
- **WHEN** the kernel's first record after a new connection is numbered 8, the last one logged is 2, and it says that 2 were dropped
- **THEN** the log has a `records-lost` record from 2 to 8 with a count of 3 before it, and `rhizo audit verify` reports 3 missing records

### Requirement: The server's queue is bounded
The server SHALL keep at most 16 messages read from the kernel and not yet
handled, and read no more until there is room. What handles them SHALL never
wait for the kernel to read.

#### Scenario: The kernel reads nothing for a while
- **WHEN** a client's request is stuck on its way to the kernel and a watch ends
- **THEN** replies and records the kernel sends are still handled
