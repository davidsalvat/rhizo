# Delta: isolation

## ADDED Requirements

### Requirement: Queues find the room they count
What a cell with a memory limit counts for its pipes, sockets and channels
SHALL stay set aside for it while it has them, whatever other cells take
before the queues fill. Filling them SHALL take nothing from what is set aside
for other cells nor from what the kernel keeps.

#### Scenario: Queues that fill late
- **WHEN** a cell makes queues that its memory limit counts, a cell without a limit then takes all the memory it can, and the first fills its queues
- **THEN** no write is refused, another cell with a limit still gets all of it, and a new cell runs once the queues are gone

#### Scenario: Connections on the card
- **WHEN** a cell with a limit connects its sockets through the network card after another cell took the memory left
- **THEN** each connection has its buffers, and they are given back once the cell ends

### Requirement: Queues without a limit ask
A queue of a cell without a memory limit SHALL grow only into memory neither
set aside for cells with a limit nor kept by the kernel.

#### Scenario: Refused beside a promise
- **WHEN** a cell without a limit fills pipes or sockets until the rest of the memory is promised or the kernel's
- **THEN** its write fails with `ENOMEM` or `ENOBUFS`, it goes on running, and a cell with a limit still gets all of it

### Requirement: Queues nobody counts ask
A queue that no cell counts, that of a connection not accepted yet, SHALL grow
only into memory neither set aside for cells with a limit nor kept by the
kernel, whoever sends to it.

#### Scenario: Connections filled and left
- **WHEN** a cell with a memory limit fills connections that nobody accepts and closes them, with the rest of the memory promised
- **THEN** its writes are refused with `ENOBUFS`, and another cell with a limit still gets all of it

#### Scenario: Connections from outside, reset
- **WHEN** the host fills connections to a cell with a memory limit that accepts none, and resets them with the rest of the memory promised
- **THEN** their memory is free at once, and another cell with a limit still gets all of it

### Requirement: A refused queue loses nothing
A write to a queue that cannot grow SHALL move none of its bytes, or return the
count of those it moved. A datagram SHALL be refused whole. Input for a cell
that has no memory for it SHALL wait.

#### Scenario: Write that meets the end of memory
- **WHEN** a write larger than the queue's buffer finds no memory for the rest, and is made again later from where its count ended
- **THEN** the reader gets every byte once and in order
