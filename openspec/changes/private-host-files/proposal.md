# Keep files with a cell's memory to their owner

## Why

A saved cell is all it knew: memory, registers, files and queued messages.
`rhizo save`, `snapshot upgrade`, `module build` and `module approve` write it
with the default permissions, which on most hosts let every local user read
it.

All but `snapshot upgrade` write first to a file whose name replaces the
extension by `partial`. Two saves at once to `agent.1` and `agent.2` share
`agent.partial`: one cell's memory can end under the other's name, and that
save reports success. A link left at that name is followed.

## What Changes

- One function writes every file that holds a cell's memory: a new file with
  a random name in the same directory, made exclusively with mode 0600,
  renamed once whole and removed on a failure. It follows no link, and
  refuses to replace what is not a regular file.

## Out of scope

- Encrypting or signing snapshots.
- Files saved before this change keep their permissions.

## Impact

- Specs: `control-plane` (a new requirement).
- Code: `cli/src/private.rs` (new) and its four callers. No kernel code.
- `snapshot upgrade` to a device such as `/dev/stdout` is refused; it wrote
  there before.
- A module file that other users of the host are to load needs `chmod`.
