# Reporting an edge once

## Why

`epoll` takes `EPOLLET` and reports the entry like any other. That was held to be the same for a program that reads until `EAGAIN` before it waits. Bun does not: it wakes its loop through an event counter that it lists with `EPOLLET` and never reads. After the first wake-up its `epoll_pwait` returns at once, for ever, so a Bun cell with nothing to do uses a whole CPU.

## What Changes

- An `EPOLLET` entry of a pipe or an event counter is reported once for a change, and again only after another.
- Sockets stay level-triggered, and the spec says so.

## Impact

- Specs: `linux-abi`.
- Code: `rhizo-fs` (`edges`), `rhizo-abi` (`epoll_wait`).
- Snapshots: no change of format.
