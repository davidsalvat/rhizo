# Proposal

## Why

What copies share of a template's files, directories and open objects stays
until its last copy ends (`keep-template-files`, `keep-template-directories`,
`keep-template-objects`). The volumes that were the template's alone should
stay as its files do.

## What Changes

- What copies share of a template's volumes stays until none of them does, for
  the same templates and as long.
- A volume on disk is still detached with the last cell that has it.

## Impact

- Specs: `isolation`.
- Code: `rhizo-fs` (`HeldFiles`, `view`), the kernel's `views` and `publish`.
- Memory: at most what the template's volumes take, the host's as before.
