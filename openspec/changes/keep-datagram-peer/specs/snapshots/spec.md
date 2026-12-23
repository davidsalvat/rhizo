## ADDED Requirements

### Requirement: Format version 21
Format version 21 SHALL record the peer of a connected datagram socket. A
record that gives a peer to any other socket, or the address 0.0.0.0 as
one, SHALL be refused as corrupt. Files of version 20 SHALL be upgraded
with no peer.

#### Scenario: Upgrade from 20
- **WHEN** a version 20 file is upgraded
- **THEN** it differs only in its version and checksum, and its datagram sockets come back not connected, as version 20 resumed them
