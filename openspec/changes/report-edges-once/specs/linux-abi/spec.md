# linux-abi

## MODIFIED Requirements

### Requirement: Waiting on descriptors
The kernel SHALL implement `poll` (x86_64), `ppoll`, `select`, `pselect6`,
`epoll_create1` (and `epoll_create` on x86_64), `epoll_ctl`, `epoll_wait`
(x86_64) and `epoll_pwait` with Linux semantics for the events `POLLIN`,
`POLLOUT`, `POLLERR`, `POLLHUP`, `POLLRDHUP` and `POLLNVAL` (and their
`EPOLL*` equivalents), level-triggered but for the entries of "Edge-triggered
entries", with `EPOLLONESHOT`; a call with nothing ready waits until a
descriptor is ready or its timeout ends.

#### Scenario: Timeout with nothing ready
- **WHEN** a cell polls an empty pipe's read end with a 10 ms timeout
- **THEN** the call returns 0 after at least 10 ms

#### Scenario: Ready descriptor
- **WHEN** a cell waits with `epoll_pwait` on a socket that another cell then writes to
- **THEN** the call returns that socket with `EPOLLIN` and the data given at `epoll_ctl`

#### Scenario: Regular file in epoll
- **WHEN** a cell adds a regular file to an `epoll` instance
- **THEN** it receives `-EPERM`

## ADDED Requirements

### Requirement: Edge-triggered entries
An entry with `EPOLLET` for a pipe or an event counter SHALL be
edge-triggered: reported when it is ready and something changed since its
last report, and not again before the next change. No change SHALL go
unreported while the entry is ready. An entry MAY be reported once more than
on Linux after a change of another pipe, event counter or `epoll` instance of
the cell, or in a copy or a resumed cell. Entries for sockets SHALL be
level-triggered with `EPOLLET` too.

#### Scenario: A counter that is never read
- **WHEN** a cell writes to an event counter listed with `EPOLLET`, takes the report and waits again without reading the counter
- **THEN** the call waits, and a second write ends it

#### Scenario: A fork of a waiting cell
- **WHEN** a cell with a ready `EPOLLET` entry is forked and both wait on it
- **THEN** each gets a report of its own, and the fork's wait copies no tables
