## ADDED Requirements

### Requirement: Format version 21
Format version 21 SHALL record the peer of a connected datagram socket
and that a stream socket was refused. A record that gives a peer to any
other socket, or the address 0.0.0.0 as one, or a refusal to one that is
not an Inet stream or is parked, SHALL be refused as corrupt. Files of
version 20 SHALL be upgraded with no peer, and a datagram socket they mark
reset, with no address, as an open one; in a version-21 file it SHALL be
refused.

#### Scenario: Upgrade from 20
- **WHEN** a version 20 file is upgraded
- **THEN** it differs only in its version and checksum, and its datagram sockets come back not connected, as version 20 resumed them

#### Scenario: Reset datagram socket in an older file
- **WHEN** a version-20 file marks a datagram socket without an address reset, and so does a version-21 file
- **THEN** the first loads with the socket open and the second is refused
