# Reporting an edge of a socket once

## Why

`report-edges-once` left sockets level-triggered. A program that lists a connected socket with `EPOLLOUT` and `EPOLLET`, as most event loops do, finds it writable at every wait, so with nothing to do it uses a whole CPU. Measured on an idle connection: 1.4 million waits with an event in 4 s, against one on Linux.

## What Changes

- An `EPOLLET` entry of a socket that is not on the network card is reported once for a change of that socket.
- Sockets on the network card stay level-triggered, and the spec says so.

## Impact

- Specs: `linux-abi`.
- Code: `rhizo-net` (a count in each socket), `rhizo-fs` (`edges`), `rhizo-abi` (`epoll_wait`).
- Snapshots: no change of format.
- Archived after `report-edges-once`, whose requirement it changes.
