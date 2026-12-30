# Proposal

## Why

A cell with a memory limit that changes a file, or a pipe or the like, which
others share, copies it and counts the old one besides. For what a copy got from
its template that takes a list, and a look through it at each call that wants
memory at the limit. A simpler rule serves: a copy counts what it changed until
it ends.

## What Changes

- What a copy of a template with a memory limit copies of what it got from the
  template counts until the copy ends or is suspended.
- The same for what a cell still shares once it joined another domain.
- What a cell shares only with its own forks counts as before: until they let
  go of it.

## Impact

- Specs: `cell-hierarchy`.
- Code: `rhizo-fs` (`copies`), the kernel's `leaving` and templates.
- Memory: a copy may count more, for longer (D2).
