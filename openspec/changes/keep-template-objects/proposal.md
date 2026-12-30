# Proposal

## Why

What copies share of a template's files and directories stays until its last
copy ends (`keep-template-files`, `keep-template-directories`). What the
template had open should stay as its files do.

## What Changes

- What copies share of the pipes, event counters and `epoll` instances of a
  template that ended stays too, for the same templates and as long.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs` (`HeldFiles`).
- Memory: at most what the template's pipes and `epoll` lists take, the host's
  as before.
