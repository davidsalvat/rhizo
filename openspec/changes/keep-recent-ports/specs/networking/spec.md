## ADDED Requirements

### Requirement: Ports of recent connections
A new connection through the card SHALL NOT take the card port of any of the
last 1,024 connections of the boot that ended, whichever cells made them: a peer keeps
a connection it closed for a while, and may leave a new one from the same
port without the answer that opens it. Past that number the oldest ports are
free again: no connection SHALL be refused for it.

#### Scenario: Connections one after the other
- **WHEN** 600 connections to one server open and close one after the other
- **THEN** each comes from a card port of its own

#### Scenario: More connections than ports are kept
- **WHEN** 3,000 connections to one server open and close one after the other
- **THEN** every one opens, and none comes from the port of any of the 1,024 before it
