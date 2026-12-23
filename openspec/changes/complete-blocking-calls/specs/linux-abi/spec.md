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

#### Scenario: Suspended part way
- **WHEN** a cell is saved while a thread is part way through a 1 MiB write, and loaded in another kernel
- **THEN** the write returns 1,048,576 and the reader gets every byte once
