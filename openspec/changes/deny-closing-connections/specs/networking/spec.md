## ADDED Requirements

### Requirement: Closed connections follow the policy
When a cell's egress policy or the host's deny floor changes, the kernel
SHALL abort the connections cells have closed that still have bytes to
send, or wait for their peer, and that the change denies; it SHALL send
nothing more of them but the reset. Connections of a cell that ended SHALL
be held to the deny floor alone.

#### Scenario: Policy narrowed after a close
- **WHEN** a cell writes 5,000 bytes to a peer that reads slowly and closes the connection, and the host then sets its egress to `none`
- **THEN** the peer receives a reset and no further bytes

#### Scenario: Cell that ended
- **WHEN** a cell writes 5,000 bytes and ends, and the host then changes the deny floor
- **THEN** the peer receives all of them if the floor does not hold it, and no further bytes if it does

### Requirement: A changed lease moves the floor
When the card's lease changes its gateway or name servers, the kernel SHALL
reset the cells' connections to the hosts the floor then holds.

#### Scenario: Gateway moves to a connected host
- **WHEN** a cell with egress `full` is connected to a host and a renewed lease names that host as the gateway
- **THEN** the cell's next call on the connection fails with `ECONNRESET`, and connecting again with `EACCES`
