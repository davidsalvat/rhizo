## ADDED Requirements

### Requirement: Connections end with their address
When the card loses its address or a lease gives it another, the kernel
SHALL reset at once every TCP connection made from the old address and
wake who waits on it, sending nothing from that address. A lease renewed
with the same address SHALL disturb no connection.

#### Scenario: Another address
- **WHEN** a cell waits for data on a connection through the card and the lease is renewed with another address, or refused
- **THEN** its wait ends with `ECONNRESET`

#### Scenario: Same address
- **WHEN** the lease is renewed with the same address
- **THEN** the connection stays open
