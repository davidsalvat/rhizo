## ADDED Requirements

### Requirement: Datagram peers across suspend
A connected datagram socket SHALL keep its peer across suspend and
resume: it sends there without naming it and takes no datagram from
another address. The peer gives no right to reach it: what is sent after
the resume SHALL pass the egress policy the cell has then.

#### Scenario: Connected datagram socket across suspend
- **WHEN** a cell connects a UDP socket, is suspended and resumed, and sends without an address
- **THEN** the datagram reaches the peer, `getpeername` names it, the peer's answer is received and a stranger's datagram is not

#### Scenario: Peer the policy no longer allows
- **WHEN** a snapshot whose datagram socket is connected to an address outside is resumed under an egress policy that denies that address, and the cell sends
- **THEN** the send is refused and nothing leaves
