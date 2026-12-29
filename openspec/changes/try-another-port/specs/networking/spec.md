# networking (delta)

## ADDED Requirements

### Requirement: A port the peer still holds
When the peer of a connection being opened through the card acknowledges
something the kernel did not send, the kernel SHALL reset it and start again
at once from another card port, three ports at most for each connection. The
cell SHALL see one connection: the same local port, one socket in its quota,
and the errors and the 20 s of any other. Nothing else from outside SHALL make
the kernel try another port.

#### Scenario: A server that outlived the boot before
- **WHEN** a cell connects from a card port on which the server still has a connection
- **THEN** the connection opens after one more round trip, from another card port, and the cell reads the same local address as before

#### Scenario: A server that holds every port
- **WHEN** every port a connection tries is held by its peer
- **THEN** three are tried, and the connection reports `ETIMEDOUT` 20 s after it started

#### Scenario: A reset from outside
- **WHEN** the peer answers the first segment with a reset, or a router with an ICMP error
- **THEN** no other port is tried
