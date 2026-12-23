# Proposal

## Why

A cell that connects a UDP socket and is suspended loses the peer. After
the resume `send` answers `EDESTADDRREQ` and `getpeername` `ENOTCONN`, and
the socket takes datagrams from anyone. DNS clients connect their socket
and wait for an answer, which is when an agent cell is suspended. A fork
keeps the peer; only the snapshot's socket record leaves it out.

## What Changes

- The socket record of a connected datagram socket holds its peer (format
  version 21).
- After a resume the socket is connected to it again.

## Capabilities

### Modified Capabilities

- `networking`: a connected datagram socket keeps its peer across suspend.
- `snapshots`: format version 21.

## Impact

`rhizo-net` (`record.rs`, `import`, `export`) and `rhizo-snapshot` (the
version and its upgrade step). Datagrams queued at the suspend are still
dropped, as the spec says today.
