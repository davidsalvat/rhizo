## ADDED Requirements

### Requirement: Blocking writes complete
A write to a pipe or stream socket in blocking mode SHALL wait until every
byte is written and return the full count. If it cannot go on after some
bytes (a signal handler runs, with or without `SA_RESTART`; the send timeout
passes; the peer is gone; a buffer cannot be read; the descriptor is closed)
it SHALL return how many it wrote. Every byte counted SHALL be written once
and in order, also when the cell is suspended, saved, loaded or forked in
between.

#### Scenario: Larger than the pipe
- **WHEN** a thread writes 1 MiB to a blocking pipe that another thread reads 4 KiB at a time
- **THEN** the write returns 1,048,576 and the reader gets every byte in order

#### Scenario: Signal after some bytes
- **WHEN** a handled signal reaches a thread that wrote 64 KiB of 1 MiB to a full pipe
- **THEN** the write returns 65,536, also with `SA_RESTART`

#### Scenario: Entries shrunk while it waits
- **WHEN** a `writev` wrote 64 KiB to a full pipe and another thread sets the length of every entry to 0 while it waits
- **THEN** the call returns 65,536

#### Scenario: Suspended part way
- **WHEN** a cell is saved while a thread is part way through a 1 MiB write, and loaded in another kernel
- **THEN** the write returns 1,048,576 and the reader gets every byte once

### Requirement: Small pipe writes are whole
A write of at most 4,096 bytes to a pipe SHALL write all its bytes together
or, until there is room for all of them, none.

#### Scenario: Two writers
- **WHEN** two threads each write 4,096 bytes of their own letter 100 times to one blocking pipe while a third reads 1,000 bytes at a time
- **THEN** the reader gets 200 runs of 4,096 bytes, each of one letter

### Requirement: Send timeouts of long writes
`SO_SNDTIMEO` SHALL bound the whole of a blocking write on a TCP socket. On
a Unix stream socket it SHALL bound the wait since the write last moved
bytes. A write that ends so SHALL return how many bytes it wrote, or
`-EAGAIN` if none.

#### Scenario: Slow reader
- **WHEN** a thread writes 2 MiB with a send timeout of 300 ms to a peer that reads 64 KiB every 100 ms
- **THEN** on TCP the write returns a short count after about 300 ms, and on a Unix stream socket it returns 2,097,152
