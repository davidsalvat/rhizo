# Delta: cell-hierarchy

## ADDED Requirements

### Requirement: Queues ask before they grow
A channel's queue SHALL take kernel memory only as messages wait. Where no
memory limit counts its room, because the cell that made the channel has none
or ended, it SHALL grow only into memory neither set aside for cells with a
limit nor kept by the kernel. Refused, the message SHALL fail with `ENOMEM`
and move nothing.

#### Scenario: Queues beside a limit
- **WHEN** cells without a memory limit fill channels, theirs or those of cells that ended, until refused with `ENOMEM`
- **THEN** a cell with a memory limit still gets all of it, and a new cell runs

#### Scenario: Message refused memory
- **WHEN** a message with a handle is refused with `ENOMEM`
- **THEN** its receiver reads nothing, and the sender still uses the handle

### Requirement: Queues that do not ask
A message on a channel made by a cell with a memory limit, while that cell
lives, or by the host SHALL NOT be refused because of the memory other
domains took.

#### Scenario: A limited cell's channel
- **WHEN** a cell with a memory limit makes a channel and other cells then take the memory left
- **THEN** its messages are queued up to the channel's bounds

### Requirement: Copied channels are whole
A copied or loaded cell SHALL get a channel of its own with all the messages
that waited on it, or without that channel.

#### Scenario: Copy without memory for a message
- **WHEN** a cell with three messages waiting on its own channel is forked, and the memory of the second is refused
- **THEN** the copy reads end of file on that channel, and the source still reads the three
