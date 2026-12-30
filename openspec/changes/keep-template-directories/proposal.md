# Proposal

## Why

What copies share of a template's files stays until its last copy ends
(`keep-template-files`). Its directories should stay as its files do.

## What Changes

- What copies share of the directories of a template that ended stays too, and
  the tables they share with it, for the same templates and as long.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs` (`HeldFiles`).
- Memory: at most what the template's tables take, the host's as before.
