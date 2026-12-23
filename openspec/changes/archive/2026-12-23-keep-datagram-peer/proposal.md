# Proposal

## Why

A cell that connects a UDP socket and is suspended loses the peer. After
the resume `send` answers `EDESTADDRREQ` and `getpeername` `ENOTCONN`, and
the socket takes datagrams from anyone. DNS clients connect their socket
and wait for an answer, which is when an agent cell is suspended. A fork
keeps the peer; only the snapshot's socket record leaves it out.

A TCP socket whose connection was refused has a like fault. It connects
again when asked (#437), but not after a suspend: the record says "reset",
so the program is told `ECONNRESET` for a refusal, or for one it already
knew of, and every later `connect` answers `EISCONN`. A fork's copy does
the same.

A bound UDP socket whose address is taken, or is not the card's any more,
comes back reset. The format refuses that state for a datagram socket, so
the next snapshot of the cell cannot be read, and the cell is lost.

## What Changes

- The socket record of a connected datagram socket holds its peer (format
  version 21).
- After a resume the socket is connected to it again.
- The record of a refused socket says so if the program was not told yet
  (same version); once told it is saved as one that never connected.
  After a resume, and in a copy, it is told once and connects again.
- A datagram socket that cannot be bound again comes back open without an
  address, in a copy too.

## Capabilities

### Modified Capabilities

- `networking`: a connected datagram socket keeps its peer across suspend,
  a refused socket connects again after one, and a datagram socket that
  loses its address stays open.
- `snapshots`: format version 21.

## Impact

`rhizo-net` (`record.rs`, `import`, `export`, `fork`) and `rhizo-snapshot`
(the version and its upgrade step). Datagrams queued at the suspend are still
dropped, as the spec says today.
