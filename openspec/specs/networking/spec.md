# networking Specification

## Purpose
How cells talk: pipes, event counters, `poll`/`select`/`epoll`, Unix and TCP/UDP sockets between cells, and a virtio-net card to reach other addresses, all carried by snapshots and forks.

## Requirements

### Requirement: Loopback network between cells
Each cell SHALL have a loopback network (127.0.0.0/8) of its own, shared
with no other cell, siblings and copies included: cells talk to each other
only through channels. A TCP connection or a UDP datagram SHALL reach a
socket listening or bound at the destination address and port in the
sender's own loopback network, in order and without loss.

#### Scenario: Echo inside a cell
- **WHEN** one thread of a cell listens on a loopback port and another thread connects, sends messages and reads the replies
- **THEN** each reply equals its message and the cell exits with status 0

#### Scenario: Echo between two cells
- **WHEN** one cell listens on a loopback port and another cell connects to it, then the host grants them a channel and they exchange the same messages over it
- **THEN** the connection is refused with `ECONNREFUSED`, and over the channel each reply equals its message and both cells exit with status 0

#### Scenario: Separate networks
- **WHEN** one cell listens on 127.0.0.1:7300 and another cell, its sibling, connects to that address and then binds that port
- **THEN** the connection is refused with `ECONNREFUSED` and the bind succeeds

### Requirement: Loopback addresses only
Binding to an address other than 127.0.0.0/8, `INADDR_ANY` or the network
card's address SHALL fail with `EADDRNOTAVAIL`. Connecting or sending to
an address outside 127.0.0.0/8 SHALL go through the network card if the
cell's egress policy allows it, fail with `EACCES` if not, and with
`ENETUNREACH` when the kernel has no card or no address. Port 0 SHALL
pick a free port of the cell's loopback network in 32768–60999.

#### Scenario: Outside address
- **WHEN** a cell with egress `full` of a kernel without a network address connects to 10.0.0.1
- **THEN** it receives `-ENETUNREACH`

### Requirement: Unix sockets are named in the cell's files
Binding an `AF_UNIX` stream socket to a path SHALL create a file of type
socket at that path in the cell's tree; connecting to that path SHALL reach
the socket listening there; once that socket is closed, connecting SHALL
fail with `ECONNREFUSED`.

#### Scenario: Unix echo
- **WHEN** a cell binds a Unix socket to `sock`, listens, connects to `sock`, accepts and exchanges bytes
- **THEN** the bytes arrive and `stat("sock")` reports a socket

### Requirement: Sockets across suspend and resume
Suspending a cell SHALL park each of its connected (or connecting) stream
sockets — TCP on the loopback network or through the network card, Unix
stream sockets and socket pairs — in the kernel: the connection stays open
with its peer, its sequence numbers and windows, its unread and
unacknowledged bytes and its options; the kernel keeps acknowledging and
retransmitting for it and keeps the bytes its peer sends, up to the
socket's receive bound.

#### Scenario: Listener and connection survive
- **WHEN** a cell holding a listening socket and an established loopback connection to itself is suspended and resumed
- **THEN** the connection is still open and carries bytes, and a new client can connect to the listener and be accepted

### Requirement: Receive bound of a parked connection
A parked connection SHALL keep the bytes its peer sends up to the socket's
receive bound: 256 KiB on loopback and Unix sockets, 64 KiB through the
card, where the advertised window then closes until the cell reads.

#### Scenario: Peer writes to a parked connection
- **WHEN** the peer of a parked loopback connection sends until it would block
- **THEN** it has sent exactly the receive bound and waits as for a slow reader, and after the resume the cell reads all of it and the peer can send again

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

### Requirement: Listeners across suspend
Listening sockets SHALL be parked the same way: the listener keeps its
address, connections made while the cell is suspended wait in its backlog
(beyond it they are refused, as for a busy server), and after the resume
the cell accepts them and those made before the suspend.

#### Scenario: Client of a suspended server
- **WHEN** a client connects to a loopback server between the server's suspend and its resume
- **THEN** the server accepts that connection after its resume and serves it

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

### Requirement: Sockets across fork
A forked cell, and a cell spawned from a template, SHALL get a loopback
network of its own, where its source's listening and bound datagram
sockets are bound again at their addresses; it SHALL get a copy of
sockets never bound and see inherited connected (or connecting) stream
sockets reset. The source's sockets are unchanged, and its peers see
nothing of the fork.

#### Scenario: Forked servers
- **WHEN** a cell whose server thread waits in `accept` is frozen as a template, two cells are spawned from it, and a client thread in each connects to its own cell's port
- **THEN** each server accepts only its own cell's client and answers it

### Requirement: Inherited connections reset in a fork
The child's first call on an inherited connection (`read`, `write`,
`recv`, `send`, `connect` or `SO_ERROR`) SHALL fail with `ECONNRESET`;
later reads return 0 and later writes fail with `EPIPE` (the kernel sends
no signal: as with `SIGPIPE` ignored), `getpeername` fails with
`ENOTCONN`, and it polls as a reset socket.

#### Scenario: Connection of a fork
- **WHEN** a cell with an established loopback connection is forked
- **THEN** the child reads `ECONNRESET`, then 0, and writing fails with `EPIPE`, while the parent's connection still carries bytes both ways

### Requirement: Waiting cells use no CPU
A cell waiting on descriptors SHALL not run until one of them may be ready
or its timeout ends; other cells run meanwhile. A change to a socket SHALL
wake only the cells waiting on that socket.

#### Scenario: Server waits for its client
- **WHEN** a server cell blocks in `accept` and a client cell is spawned later
- **THEN** the server does not run until the client connects, then both finish

#### Scenario: A change wakes the waiters of its socket only
- **WHEN** a waiter blocked after looking at one connection and bytes are sent on another connection
- **THEN** the waiter is not woken; bytes sent on its own connection wake it once

### Requirement: Network card
The kernel SHALL drive a virtio network device attached through virtio-mmio
(version 2) on QEMU `virt`, QEMU `microvm` and Firecracker, found in the
device tree (AArch64) or in the `virtio_mmio.device=` command-line option
(x86_64), or, when there is none, through the modern virtio-pci transport
on QEMU `q35`, QEMU `virt` and Cloud Hypervisor, found on PCI bus 0 through
the configuration space the ACPI MCFG (x86_64) or the device tree's generic
ECAM host bridge (AArch64) gives.

#### Scenario: Card found
- **WHEN** the kernel boots on QEMU with a virtio-net device
- **THEN** it reports the card's MAC address and its network address

#### Scenario: Card found on PCI
- **WHEN** the kernel boots on QEMU `q35` with a `virtio-net-pci` device
- **THEN** it reports the card at `virtio-pci 00:DD.0` and the in-kernel test reaching the host's echo server passes

### Requirement: Network address
The kernel SHALL take its address from the command line: `ip=dhcp`
(DHCPv4) or `ip=ADDR/PREFIX` with an optional `,GATEWAY`.

#### Scenario: DHCP
- **WHEN** the kernel boots on QEMU's user network with `ip=dhcp`
- **THEN** it gets an address in 10.0.2.0/24 and cells can reach the host

### Requirement: Connections to the outside
A cell SHALL open TCP connections and exchange UDP datagrams with hosts
outside the kernel through the card with the same socket calls, blocking,
readiness and timeouts as on loopback; such connections SHALL be parked on
suspend, re-attached on resume and reset in forks like loopback
connections.

#### Scenario: Echo from the host
- **WHEN** a cell connects to a TCP echo server on the host, sends messages and reads the replies
- **THEN** each reply equals its message and the cell exits with status 0

### Requirement: Receive buffers
The network card driver SHALL keep receive buffers offered to the device
that add up to at least 65,562 bytes (a 64 KiB frame and its virtio-net
header) while frames wait for the kernel to take them, so that a device
that hands over a frame only when that much is offered (Firecracker) still
delivers bursts of frames.

#### Scenario: Device that waits for 64 KiB
- **WHEN** a device delivers frames only while the offered receive buffers add up to 65,562 bytes, and a burst arrives before the kernel polls the card
- **THEN** at least 16 frames of the burst are delivered, and the kernel receives them all

#### Scenario: Echo from the host on Firecracker
- **WHEN** the kernel boots on Firecracker with a tap device, `ip=172.16.0.2/24,172.16.0.1` and a TCP echo server on the host's tap address
- **THEN** a cell's messages to the echo server come back and the cell exits with status 0, with one CPU and with four

### Requirement: PCI memory BARs
The kernel SHALL keep the addresses the firmware or the VMM gave a virtio
network function's memory BARs and SHALL give those left without one a
naturally aligned address from the host bridge's 32-bit memory window
(AArch64); it SHALL then enable memory decoding and bus mastering. A
function whose virtio structures are missing or lie outside their BAR
SHALL be reported and skipped.

#### Scenario: QEMU virt without firmware
- **WHEN** the kernel boots on QEMU `virt` with a `virtio-net-pci` device
- **THEN** it assigns the BARs, brings the card up and reaches the host's echo server

### Requirement: TCP_NODELAY on a connection through the card
Setting `TCP_NODELAY` on a TCP connection through the network card SHALL
take effect at once, whether it was set before connecting or after.

#### Scenario: Set after connecting
- **WHEN** a cell sets `TCP_NODELAY` on an established connection to the outside and writes twice before the peer acknowledges the first write
- **THEN** the card sends both writes without waiting for the acknowledgment

### Requirement: Parked sockets answer only their own record
A listener or connection parked by a suspend SHALL be re-attached only to
the cell that parked it, by a snapshot record carrying the key it was
parked with. Keys SHALL be
derived from a secret the kernel holds and no snapshot contains, so that
no key can be guessed from the order of suspends or from other keys.

#### Scenario: Forged keys
- **WHEN** records with keys 0 to 63, and keys next to the keys of two parked connections, are imported
- **THEN** each comes back as a new socket in its record's own state, and both parked connections come back only for their own records

### Requirement: Ephemeral ports per boot
Each loopback network SHALL give ports for `bind` to port 0 and implicit
binds from 32768 to 60999, starting at a place chosen from the kernel's
randomness of the boot, then in order, skipping its own ports in use. A
socket through the card SHALL keep its network's port for its cell, while
the card port is chosen by the kernel at random among free ones and is
shown to no cell.

#### Scenario: Two boots
- **WHEN** 64 kernels with different boot identities each take one ephemeral port
- **THEN** every port is in the range and nearly all differ

#### Scenario: A host that keeps closed connections
- **WHEN** the laptop workload runs several times in a row on Firecracker or Cloud Hypervisor against one fake model server
- **THEN** every run's agent turns take about as long as on QEMU, not the 1 s of a connection retried after a refused first SYN

#### Scenario: Ports of other domains
- **WHEN** a cell takes 1000 ports and connections to the outside while a cell of another domain takes ephemeral ports and reads them with `getsockname`
- **THEN** the second cell reads the same ports as when it runs alone

### Requirement: Wait queues per socket
Each socket SHALL keep a wait queue of the cells whose waiting calls looked
at it. These changes SHALL wake the waiters on its queue: bytes or a
datagram queued, room for a writer whose peer's queue was full, a
connection to accept, a shutdown, a close, a reset, and a change of a
connection through the network card. The queues SHALL NOT be part of a
cell's snapshot: a resumed or forked cell makes its waiting calls again.

#### Scenario: A writer waits for room
- **WHEN** a writer blocked on a full connection and the reader reads from it
- **THEN** the writer is woken; a later read from a queue that is no longer full wakes nobody

#### Scenario: A frame from the wire
- **WHEN** a waiter blocked on a connection through the network card and the answer arrives
- **THEN** the waiter is woken, and a waiter on a loopback socket is not

### Requirement: Connections to the outside wait for silent peers
A TCP connection through the card SHALL give up on its peer only after 20 s
without an answer, while it is being opened (it then reports `ETIMEDOUT`)
or while bytes it sent wait for their acknowledgment (`ECONNRESET`). An
open connection with nothing outstanding SHALL stay open however long its
peer stays silent. A connection the cells closed SHALL be aborted only if
its peer has not finished closing after 60 s.

#### Scenario: A model that thinks for 45 s
- **WHEN** a cell sends a request over a connection to the outside, the peer acknowledges it and answers 45 s later
- **THEN** the cell receives the answer on the same connection

#### Scenario: An idle kept-alive connection
- **WHEN** a connection to the outside carries nothing for ten minutes and the cell then sends on it
- **THEN** the peer's reply arrives on the same connection

#### Scenario: A peer that vanishes
- **WHEN** a cell sends bytes to a peer that no longer answers
- **THEN** the connection reports `ECONNRESET` after the 20 s timeout

#### Scenario: Reconnecting
- **WHEN** a connection to the outside is reset by its peer, or its peer closes it between two requests, and the cell opens a new one
- **THEN** the new connection is open and carries an echo within a second

#### Scenario: Nobody answers
- **WHEN** a cell connects to an outside address whose machine never answers, or that no machine has
- **THEN** the connection reports `ETIMEDOUT` after 20 s, also if the cell was suspended and resumed or forked before it was told, and the socket can connect again

### Requirement: Frames from the network are hostile input
The kernel SHALL treat every frame the card delivers as written by anyone
on the network. No sequence of frames SHALL panic the kernel, open or close
a socket, change another cell's sockets or connections (except one whose
peer's addresses the frames carry, which TCP and ARP do not authenticate),
send a cell's bytes to any host but its connection's peer, or keep kernel
memory once the sockets it reached are closed.

#### Scenario: Hostile frames next to another cell's connection
- **WHEN** a host on the network sends valid, changed, cut, replayed or random frames (TCP to listening, closed and connected ports, UDP, IPv4 fragments and options, ICMP, ARP, DHCP replies) while a cell's connection exchanges data with another host
- **THEN** the kernel does not panic, the number of open sockets does not change, that connection receives exactly the bytes its peer sent, its bytes leave only towards its peer, and once every socket is closed the kernel heap holds what it held before

#### Scenario: Hostile DHCP server
- **WHEN** a card asking for a lease receives changed, cut or random DHCP replies
- **THEN** the kernel does not panic, and the card's address, if it has one, is a unicast address

### Requirement: A flood cannot hold the kernel
One poll of the card SHALL take at most one receive ring of frames (64)
and then ask to be polled again at once, so that frames arriving faster
than the kernel handles them cannot hold the CPU that polls the card.

#### Scenario: Flood
- **WHEN** frames keep arriving faster than the kernel handles them
- **THEN** a poll of the card returns after 64 frames and asks to be polled again at once

### Requirement: Ephemeral ports per cell
Each cell SHALL take its ephemeral ports in order from a start of its own,
chosen from the kernel's secret for the cell's identifier, so that the
ports a cell gets do not depend on how many ports other cells took.
Sockets the kernel opens for itself SHALL keep an order of their own. A
resumed or forked cell, which has a new identifier, SHALL start elsewhere
than the cell it came from.

#### Scenario: Other cells' binds
- **WHEN** a cell binds a socket to port 0, another cell binds 100 sockets to port 0 and closes them, and the first cell binds another
- **THEN** the first cell's second port follows its first

#### Scenario: Starts of different cells
- **WHEN** 64 cells each take their first ephemeral port
- **THEN** every port is in the range and nearly all differ

### Requirement: Egress policy per cell
Each cell SHALL have an egress policy: `none` (the default of a root the
host creates without one), `model` (the endpoints the host names as the
model), a list of rules (protocol, IPv4 prefix, port range) or `full`.
`connect` and datagrams to a destination the policy does not allow SHALL
fail with `EACCES`; loopback SHALL NOT depend on it.

#### Scenario: Each level
- **WHEN** cells with egress `none`, `model`, a rule for the host's echo server, and `full` each connect to the model endpoint, to the echo server and to another host address
- **THEN** each succeeds exactly where its policy allows and receives `EACCES` elsewhere

#### Scenario: Default
- **WHEN** the host runs a cell without an egress policy and it connects to the model endpoint
- **THEN** it receives `EACCES`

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

### Requirement: Egress only narrows
A child's egress policy SHALL be within its parent's, a moved cell's
SHALL become its intersection with the new parent's, and only the host
SHALL widen a policy (that of a root, or within the parent's). Narrowing
a live cell's policy SHALL reset its connections the new one denies.

#### Scenario: Child asks for more
- **WHEN** a cell with egress `model` is given a child with egress `full`
- **THEN** the creation is refused and no cell is made

### Requirement: Inbound datagrams follow the policy
A datagram from the network SHALL reach a cell's socket only if the
cell's egress policy allows its source address and port; others SHALL be
dropped.

#### Scenario: Stranger's datagram
- **WHEN** a host outside the policy of a cell with egress `model` sends UDP datagrams to that cell's bound port
- **THEN** the cell receives none of them, and receives those the model endpoint sends

### Requirement: Sockets stay with their cell
A socket SHALL carry the egress policy of the cell that made it and SHALL
reach no other cell, except the copies of its own cell made by a fork,
which have the same policy.

#### Scenario: Borrowed connection
- **WHEN** a cell with egress `none` receives, over a channel, a connected socket of a cell with egress `full`
- **THEN** the transfer is refused with `EPERM`, and nothing the first cell does puts a byte on the card

### Requirement: Egress denials are audited
Each refusal by an egress policy or the deny floor SHALL be counted in an
audit record naming the cell, its domain, the destination and the protocol.
The first four different destinations of a cell in a second SHALL each be
recorded at once, with a count of their repeats after the second; the others
SHALL be counted in one record that names the last.

#### Scenario: Denial storm
- **WHEN** a cell with egress `none` tries 10,000 connections to the outside in one second and the audit ring has room
- **THEN** the host's audit log holds at most nine records for that second, whose counts add up to 10,000

#### Scenario: A harmless attempt first
- **WHEN** a cell is refused 192.0.2.1:80 and then 198.51.100.7:443 in the same second
- **THEN** the log names both

### Requirement: TCP servers behind a channel
An unmodified TCP server SHALL serve an unmodified TCP client of another
cell through the `relay` program of `cells`, which runs beside each: it
listens on the client's local port and opens a channel to the server's
cell (message right) per connection, and on the server's side accepts
each channel on the inbox and connects to the server's local port. Bytes
SHALL arrive whole and in order both ways; either side closing SHALL end
the connection once what it sent is delivered.

#### Scenario: Tool server behind a channel
- **WHEN** a tool server cell listens on 127.0.0.1:7700, a client cell whose relay listens on the same port of its own network and holds the message right on the server cell connects twice and sends a short and a 100,000-byte request
- **THEN** each reply arrives whole and in order, the server sees each connection end after its requests, and the client exits with status 0

#### Scenario: No message right
- **WHEN** the client cell's relay holds a handle on the server cell without the message right
- **THEN** the client's connection reads end of file with nothing received, and the server sees no connection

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

### Requirement: Openings for one cell
The host SHALL be able to mark a rule of a cell's egress policy, for one
address, one TCP port, as opening the deny floor. It SHALL open it for the
cells that hold the mark only, and go with them. No request of a cell and no
`full` policy SHALL set or give a mark.

#### Scenario: Another cell with the same destination
- **WHEN** a cell runs with `--egress model --llm http://192.168.1.5:8080`, and another with egress `full` connects to 192.168.1.5:8080
- **THEN** the first connects, the second gets `EACCES`, and so does a cell started after the first has ended

#### Scenario: A rule without the mark
- **WHEN** a cell's policy allows 192.168.1.5:8080 by a rule the host did not mark
- **THEN** its connection fails with `EACCES`

### Requirement: Who inherits an opening
A fork or a template copy SHALL keep the marks of the policy it copies. A
child's rule SHALL be marked when, and only when, a marked rule of its parent
contains it. A cell moved under another SHALL keep a mark only where both have
it. A mark given to a cell SHALL NOT reach the children it has already.

#### Scenario: A child that uses the model
- **WHEN** an agent with the model's rule marked makes one child with that rule and one with egress `none`, and is forked
- **THEN** the first child and the fork reach the model, and the second child does not

#### Scenario: A mark given late
- **WHEN** the host marks the model's rule of a root whose child has the same rule, then sets the child's policy to that rule again
- **THEN** the child gets `EACCES` for the model until its own policy is set, and reaches it afterwards

#### Scenario: A child with more than the model
- **WHEN** an agent whose policy is a range that holds the model and the model's rule, marked, asks for a child with `full` and for one with that range
- **THEN** the first is refused, as `full` is not within the agent's policy, and the second is made and gets `EACCES` for the model

### Requirement: Openings are not in files
A mark SHALL NOT be written in a snapshot, a bundle or a module, nor taken from
one, whatever its bytes say.

#### Scenario: Loaded elsewhere
- **WHEN** a cell with a marked rule is saved, and loaded with egress for the same destination but no mark
- **THEN** its connection there fails with `EACCES`, until the host gives the mark by name

### Requirement: An opening taken away
When a policy change or a move takes a mark from a cell, the kernel SHALL reset
the cell's connections that only the mark let through.

#### Scenario: Policy changed under a connection
- **WHEN** a cell is connected through a marked rule and the host sets its policy to the same rule without the mark
- **THEN** the connection is reset, and connecting again fails with `EACCES`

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
