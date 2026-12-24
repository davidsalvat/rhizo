## MODIFIED Requirements

### Requirement: A floor under every policy
The kernel SHALL hold a deny floor that no policy reaches, `full` included.
By default it SHALL hold the host's own addresses as the guest sees them
(QEMU's gateway, the tap's host address, the name servers), every private,
reserved, loopback and link-local range (10.0.0.0/8, 172.16.0.0/12,
192.168.0.0/16, 100.64.0.0/10, 0.0.0.0/8, 240.0.0.0/4, 127.0.0.0/8,
169.254.0.0/16), and the card's own address and network. Only what the host opens explicitly is let through.

#### Scenario: Host services behind the gateway
- **WHEN** a cell with egress `full` on QEMU's user network connects to the gateway on a port of a host service, and to the model endpoint on the gateway
- **THEN** the first fails with `EACCES` and the second succeeds

#### Scenario: Cloud metadata
- **WHEN** a cell with egress `full` connects, or sends a datagram, to 169.254.169.254
- **THEN** it fails with `EACCES`

#### Scenario: Another cell behind the card's address
- **WHEN** a cell listens on TCP and UDP port 7500 of every address, and a cell of another domain with egress `full` connects and sends to port 7500 of the card's address, before and after the host opens that address
- **THEN** before, each fails with `EACCES`; after, the connection is still being made 200 ms later and the datagram is sent; the listener hears nothing either time

#### Scenario: Public addresses
- **WHEN** a cell with egress `full` connects to an address outside those ranges and the card's network
- **THEN** the floor does not refuse it

## ADDED Requirements

### Requirement: What opens the floor
A rule the host opens for one address SHALL let its protocol and ports
through the floor. A rule for a range SHALL let them through to private
addresses and the card's network, but never to the card's gateway, name
servers, own address or broadcast address, to multicast, nor to what the
host denies by name.

#### Scenario: A range around the gateway
- **WHEN** the host opens 10.0.0.0/8 and the card's gateway is 10.0.2.2
- **THEN** a cell with egress `full` reaches 10.1.2.3, and gets `EACCES` for 10.0.2.2

### Requirement: The floor follows the card's network
When the card's lease changes its address or prefix, the floor SHALL hold
the new network and no longer the old one, and the kernel SHALL reset the
cells' connections to the hosts it then holds.

#### Scenario: A wider network
- **WHEN** a cell is connecting to a public host and a renewed lease has a prefix that takes that host in
- **THEN** the connection is reset, and connecting again fails with `EACCES`
