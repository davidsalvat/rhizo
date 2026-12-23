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

### Requirement: Refused sockets across suspend and fork
A stream socket whose connection was refused SHALL, after a resume and in
a fork's copy, report the refusal once if the program was not told of it
before, and then connect again, from the port the program bound if it
bound one.

#### Scenario: Refusal not yet told
- **WHEN** a cell is suspended after its connection was refused and before a call reported it, and is resumed
- **THEN** the next call that reports the socket's error gives `ECONNREFUSED`, and the next `connect` starts a connection

#### Scenario: Refusal already told
- **WHEN** a cell is suspended after a call reported `ECONNREFUSED`, and is resumed
- **THEN** the socket has no error and the next `connect` starts a connection

### Requirement: Datagram sockets without their address
A datagram socket whose address is taken after a resume or in a fork's
copy, or is not the machine's any more, SHALL come back open without an
address, with its peer if it has one. Whatever a socket's state, a
snapshot of its cell SHALL be readable.

#### Scenario: Address gone after a resume
- **WHEN** a cell with a datagram socket bound to the card's address is resumed on a machine with another address, and is suspended and resumed again
- **THEN** both resumes succeed, `getsockname` gives no address and the next send takes a free port

## MODIFIED Requirements

### Requirement: Sockets after a resume
Resuming the snapshot in the same kernel SHALL give the cell the same
connection back: same peer, every byte in order, a peer's close or reset
during the suspend reported as it would have been without it.
Other sockets hold nothing while the cell is suspended: on resume a socket
that was not bound is recreated and a bound datagram socket is bound again
at its address; datagrams queued on it are dropped.

#### Scenario: Loopback connection across suspend of one end
- **WHEN** two cells exchange messages over a loopback TCP connection and one of them is suspended and resumed after every scheduling step until both exit
- **THEN** every message arrives once and in order and both cells exit with status 0

#### Scenario: Connection to the host across suspend
- **WHEN** a cell exchanging messages with the host's TCP echo server through the card is suspended repeatedly, with the card polled while it is suspended, and resumed each time
- **THEN** every echo arrives intact and the cell exits with status 0
