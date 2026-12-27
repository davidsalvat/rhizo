## ADDED Requirements

### Requirement: Closing connections let the kernel rest
A kernel with no cell to run SHALL look at the network card at most every
10 ms on its own account while all the card's sockets are connections that
their cells closed, with every byte sent acknowledged. It SHALL poll the card
as for a connection in use while any other socket is on it, or while bytes a
cell sent wait for their acknowledgment.

#### Scenario: A peer that does not close
- **WHEN** a cell closed its only connection to the outside, the peer acknowledged all of it and does not close its side
- **THEN** the kernel looks at the card seldom until the peer closes or the connection is given up

#### Scenario: Last bytes on their way
- **WHEN** a cell closes a connection right after it wrote to it
- **THEN** the card is polled as for a connection in use until the peer has acknowledged the bytes

#### Scenario: Another connection
- **WHEN** a second connection is open beside the one that is closing
- **THEN** the card is polled as for a connection in use

### Requirement: Peers of connections that gave way
A connection given up because its peer did not close SHALL be reset. The card
port of a connection that gave way, whose peer is not told, SHALL not be used
by a new connection or socket until 1,024 more gave way.

#### Scenario: Given up
- **WHEN** a peer has not closed its side 60 s after the cell closed its own
- **THEN** the peer receives a reset

#### Scenario: Many give way
- **WHEN** a cell opens and closes 600 connections to a server that keeps its side open, each giving way to the next
- **THEN** no two of them come from the same port
