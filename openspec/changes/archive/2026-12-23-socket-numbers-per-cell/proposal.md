# Proposal

## Why

`fstat`, `newfstatat` and `statx` on a socket report, as its inode number,
its place in the kernel's one table of sockets. A new socket takes the
lowest free place, so a cell that opens a socket and looks at its number
learns which places every other cell holds. Two cells of different domains
with no handle on each other and no network can signal this way: one opens
or closes sockets, the other opens one and reads its number. It is a
storage channel, exact and with no timing involved, which "No storage
channel between domains" forbids and the inventory in `docs/security.md`
does not list.

## What Changes

- A socket's inode number is the number of its open file description in the
  cell's own table. Pipes, event counters and `epoll` instances already
  report numbers of the cell's own.
- The number is the same through every duplicate of the descriptor, differs
  between two open sockets, and stays the same across suspend and resume.

### Out of scope

A socket, a pipe and an event counter of one cell may still share a
number, as before; their types tell them apart.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `isolation`: numbers of sockets tell a cell nothing about others.

## Impact

- `crates/rhizo-fs` (`fstat`): one line. No other path changes.
