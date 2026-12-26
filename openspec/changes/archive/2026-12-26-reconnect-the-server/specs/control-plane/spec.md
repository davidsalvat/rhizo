# control-plane

## ADDED Requirements

### Requirement: The server connects again
When its vsock connection to the kernel ends and the VM runs on, the server of
`rhizo up` SHALL connect again with the kernel's secret, and answer each
request in flight, a watch too, with an error. It SHALL never send a request
again by itself. The audit log SHALL then say after which record some may be
lost, and between which two some are.

#### Scenario: The audit log cannot be written for a while
- **WHEN** the server waits to write the audit log while replies to a client fill the kernel's queue until the kernel ends the connection, and the log can then be written
- **THEN** each of the client's requests gets one reply or error, `rhizo ps` answers, and the audit log has a `reconnected` record

#### Scenario: A request while there is no connection
- **WHEN** a client asks for something before the server is connected again
- **THEN** it gets an error at once that says nothing was done, and the same request on the same client connection is answered later

#### Scenario: Connections the kernel does not take
- **WHEN** the kernel ends new connections before its hello, then takes one
- **THEN** only that one counts as connected, and the audit log has one `reconnected` record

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
