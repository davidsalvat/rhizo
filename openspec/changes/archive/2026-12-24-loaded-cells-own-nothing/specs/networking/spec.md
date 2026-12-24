## ADDED Requirements

### Requirement: Loaded cells take no parked socket
A cell made from bytes SHALL take no connection, listener or channel
endpoint of another cell, whatever its file says, and however it is loaded:
alone, under a parent, from a diff, as a template or in a subtree. A parked
connection taken back SHALL be subject to its cell's egress policy and
budget from its first use.

#### Scenario: Copy with no network
- **WHEN** a cell with a connection through the card is suspended and saved, the file is loaded in the same boot as a root with egress `none`, and the loaded cell runs to its end
- **THEN** the loaded cell's connection is reset and it sends and receives nothing on it, and the original, resumed after it, finishes its exchange with every byte in order

#### Scenario: Edited socket type
- **WHEN** the file of a suspended cell holding a channel endpoint is changed so that the endpoint's record says it is a stream and no handle is recorded, and is loaded and resumed
- **THEN** the loaded cell reads no message of the channel and sends none, and the original, resumed after it, reads the message sent to it meanwhile

## MODIFIED Requirements

### Requirement: Sockets after a resume
Resuming a suspended cell in place SHALL give it the same connection back: same peer, every byte in order, a peer's close or reset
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

### Requirement: A parked socket comes back once
A parked socket SHALL be re-attached only to the suspended cell that parked
it, when that cell is resumed in place. In any other cell made from its
snapshot a connection comes back reset: its next call fails with
`ECONNRESET`, later reads return 0 and later writes fail with `EPIPE`, and
it polls as `POLLIN | POLLOUT | POLLHUP | POLLRDHUP`, with `POLLERR` until
the reset is reported; no call on it waits. A listener is bound again at its address and listens again (reset
if the address is taken).

#### Scenario: Listener survives, connection resets
- **WHEN** a cell holding a listening socket and a connection is suspended and saved, and the file is loaded in the same boot and resumed
- **THEN** the loaded cell's connection reads `ECONNRESET`, then 0, writing to it fails with `EPIPE`, and a new client can connect to its listener and be accepted

#### Scenario: Another boot
- **WHEN** a snapshot record of a parked connection is restored by a kernel with another boot identity
- **THEN** the socket is reset

### Requirement: Discarded snapshots close their sockets
The snapshot of a suspended cell discarded without being resumed SHALL
close the sockets that cell parked, and no other cell's
(the peers of its connections see the end of the stream, connections
waiting on its listeners are reset).

#### Scenario: Discarded snapshot
- **WHEN** a suspended cell's snapshot is discarded
- **THEN** its parked sockets close and the kernel holds no socket of it

#### Scenario: Discarded copy
- **WHEN** a suspended cell is saved, the file is loaded, and the loaded cell is killed, before its first resume or after it
- **THEN** the suspended cell's connections, listeners and channel endpoints stay open, and it finds them whole when it is resumed

### Requirement: Parked sockets answer only their own record
A listener or connection parked by a suspend SHALL be re-attached only to
the cell that parked it, by a snapshot record carrying the key it was
parked with. Keys SHALL be
derived from a secret the kernel holds and no snapshot contains, so that
no key can be guessed from the order of suspends or from other keys.

#### Scenario: Forged keys
- **WHEN** records with keys 0 to 63, and keys next to the keys of two parked connections, are imported
- **THEN** each comes back as a new socket in its record's own state, and both parked connections come back only for their own records
