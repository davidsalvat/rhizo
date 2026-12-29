# Proposal

## Why

The pages of a published template stay until its last copy ends. Its files
should stay as its pages do: one rule for all that copies share with it.

## What Changes

- What copies share of the files of a template that ended stays until its last
  copy ends, if it was published or a copy of it went to another domain.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs` (files held without their cell) and `kernel/src/cell`
  (`publish.rs`, `children.rs`, `snapshot/copy.rs`).
- Memory: at most what the template's files take, the host's as before.
