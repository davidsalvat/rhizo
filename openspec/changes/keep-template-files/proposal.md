# Proposal

## Why

A published template's pages stay until its last copy ends. Its files should
stay as its pages do: one rule for all that copies share with it.

## What Changes

- The files of a published template that ended stay until no copy shares them.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs` (files held without their cell) and
  `kernel/src/cell/publish.rs`.
- Memory: at most what the template's files take, the host's as before.
