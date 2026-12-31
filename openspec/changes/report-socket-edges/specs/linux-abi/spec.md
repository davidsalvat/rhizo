# linux-abi

## MODIFIED Requirements

### Requirement: Edge-triggered entries
An entry with `EPOLLET` for a pipe, an event counter or a socket that is not
on the network card SHALL be edge-triggered: reported when it is ready and
something changed since its last report, and not again before the next change.
A change of a socket SHALL report all that is ready on it, for reading and for
writing. No change SHALL go unreported while the entry is ready. An entry MAY
be reported once more than on Linux after a change of another pipe, event
counter or `epoll` instance of the cell, or in a copy or a resumed cell. A
change of another cell's socket, but for the peer's, SHALL NOT report an entry
again. Entries for sockets on the network card SHALL be level-triggered with
`EPOLLET` too.

#### Scenario: A counter that is never read
- **WHEN** a cell writes to an event counter listed with `EPOLLET`, takes the report and waits again without reading the counter
- **THEN** the call waits, and a second write ends it

#### Scenario: A fork of a waiting cell
- **WHEN** a cell with a ready `EPOLLET` entry is forked and both wait on it
- **THEN** each gets a report of its own, and the fork's wait copies no tables

#### Scenario: A connection where nothing happens
- **WHEN** a cell lists a connected loopback socket with `EPOLLIN`, `EPOLLOUT` and `EPOLLET`, takes the report and waits again
- **THEN** the call waits, and a byte from the peer ends it with `EPOLLIN` and `EPOLLOUT`

#### Scenario: Room after a full queue
- **WHEN** a cell sends on such a socket until `-EAGAIN`, and the peer then reads all of it
- **THEN** a wait returns the socket with `EPOLLOUT`, once
